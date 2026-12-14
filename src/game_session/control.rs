use std::{io, process::ExitStatus, time::Duration};

use tokio::{process::Child, sync::mpsc, time};

use super::{SessionActivity, SessionTracker};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionCommand {
    CancelLaunch,
    Freeze,
    Resume,
    Terminate,
}

// Each launch has its own channel, even if the same instance is relaunched.
#[derive(Clone)]
pub(crate) struct SessionControl(mpsc::Sender<SessionCommand>);

impl PartialEq for SessionControl {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

pub(crate) struct SessionCommands(mpsc::Receiver<SessionCommand>);

impl SessionControl {
    pub(crate) fn channel() -> (Self, SessionCommands) {
        let (tx, rx) = mpsc::channel(1);
        (Self(tx), SessionCommands(rx))
    }

    pub(crate) fn request(&self, command: SessionCommand) {
        // Ignore repeated clicks while an action is pending, or after exit.
        let _ = self.0.try_send(command);
    }
}

impl SessionCommands {
    pub(crate) async fn prepare<T>(&mut self, launch: impl Future<Output = T>) -> Option<T> {
        tokio::pin!(launch);
        loop {
            tokio::select! {
                biased;
                command = self.0.recv() => match command {
                    Some(SessionCommand::CancelLaunch) | None => return None,
                    _ => continue,
                },
                game = &mut launch => return Some(game),
            }
        }
    }

    // None denotes a deliberate stop, which should not trigger crash diagnostics.
    pub(crate) async fn monitor(
        &mut self,
        child: Child,
        mut tracker: SessionTracker,
        mut update: impl FnMut(SessionActivity, bool),
        mut report_error: impl FnMut(&str, io::Error),
    ) -> io::Result<Option<ExitStatus>> {
        let mut process = GameProcess {
            child,
            frozen: false,
        };
        let mut activity: Option<SessionActivity> = None;
        let mut polls = time::interval(Duration::from_secs(1));
        polls.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let ready_deadline = time::Instant::now() + Duration::from_secs(60);
        loop {
            tokio::select! {
                biased;
                exit = process.child.wait() => return exit.map(Some),
                Some(command) = self.0.recv() => {
                    match (command, &activity) {
                        (SessionCommand::CancelLaunch, None) | (SessionCommand::Terminate, Some(_)) => {
                            match process.child.start_kill() {
                                Ok(()) => return process.child.wait().await.map(|_| None),
                                Err(error) => report_error("无法停止游戏进程", error),
                            }
                        }
                        (SessionCommand::Freeze | SessionCommand::Resume, Some(current)) => {
                            let freeze = command == SessionCommand::Freeze;
                            if let Err(error) = process.set_frozen(freeze) {
                                report_error(if freeze { "无法冻结游戏进程" } else { "无法恢复游戏进程" }, error);
                            } else {
                                update(current.clone(), freeze);
                            }
                        }
                        _ => {} // The command belongs to an earlier launch phase.
                    }
                }
                _ = polls.tick(), if !process.frozen => {
                    let next = tracker.poll().await.or_else(|| {
                        (activity.is_none() && !tracker.ready() && time::Instant::now() >= ready_deadline)
                            .then_some(SessionActivity::MainMenu)
                    });
                    if let Some(next) = next {
                        update(next.clone(), false);
                        activity = Some(next);
                    }
                }
            }
        }
    }
}

struct GameProcess {
    child: Child,
    frozen: bool,
}

impl GameProcess {
    fn set_frozen(&mut self, frozen: bool) -> io::Result<()> {
        if self.frozen != frozen {
            set_suspended(&self.child, frozen)?;
            self.frozen = frozen;
        }
        Ok(())
    }
}

impl Drop for GameProcess {
    fn drop(&mut self) {
        // Games can outlive the launcher. Undo our suspension on shutdown.
        let _ = self.set_frozen(false);
    }
}

#[cfg(windows)]
fn set_suspended(child: &Child, suspend: bool) -> io::Result<()> {
    use std::os::windows::io::RawHandle;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSuspendProcess(process: RawHandle) -> i32;
        fn NtResumeProcess(process: RawHandle) -> i32;
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }

    let handle = child.raw_handle().ok_or(io::ErrorKind::NotFound)?;
    // The borrowed child keeps this exact process handle alive for both calls.
    let status = unsafe {
        if suspend {
            NtSuspendProcess(handle)
        } else {
            NtResumeProcess(handle)
        }
    };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn set_suspended(_: &Child, _: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preparation_accepts_only_cancellation() {
        let (control, mut commands) = SessionControl::channel();
        for command in [
            SessionCommand::Freeze,
            SessionCommand::Resume,
            SessionCommand::Terminate,
        ] {
            control.request(command);
            assert_eq!(commands.prepare(async { 1 }).await, Some(1));
        }
        control.request(SessionCommand::CancelLaunch);
        let result = commands
            .prepare(async { panic!("cancelled launch was polled") })
            .await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn cancellation_drops_pending_launch_and_does_not_affect_relaunch() {
        let (control, mut commands) = SessionControl::channel();
        let (send, receive) = tokio::sync::oneshot::channel::<()>();
        let launch = commands.prepare(receive);
        tokio::pin!(launch);
        assert!(futures_util::poll!(&mut launch).is_pending());
        control.request(SessionCommand::CancelLaunch);
        assert!(launch.await.is_none());
        assert!(send.is_closed());

        let (next, mut commands) = SessionControl::channel();
        assert!(next != control);
        control.request(SessionCommand::CancelLaunch);
        assert_eq!(commands.prepare(async { 2 }).await, Some(2));
    }
}
