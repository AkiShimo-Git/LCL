use std::{
    net::Ipv6Addr,
    path::PathBuf,
    time::{Duration, Instant},
};

use serde::Deserialize;
use tokio::{fs, io::AsyncReadExt};

use crate::instance_servers::ServerList;

mod control;
pub(crate) use control::{SessionCommand, SessionControl};

const MAX_LINE: usize = 16 * 1024;
const POLL_LOG_LIMIT: usize = 256 * 1024;
const QUICK_PLAY_LIMIT: u64 = 16 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_PORT: u16 = 25565;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SessionActivity {
    MainMenu,
    Singleplayer { world: Option<String> },
    Connecting { server: String },
    Multiplayer { server: String },
}

impl SessionActivity {
    pub(crate) fn summary(&self) -> String {
        match self {
            Self::MainMenu => "游戏菜单".into(),
            Self::Singleplayer { world: Some(world) } => format!("单人游戏 · {world}"),
            Self::Singleplayer { world: None } => "单人游戏".into(),
            Self::Connecting { server } => format!("正在连接 · {server}"),
            Self::Multiplayer { server } => format!("多人游戏 · {server}"),
        }
    }
}

pub(crate) struct SessionTracker {
    game_dir: PathBuf,
    log_path: PathBuf,
    quick_play_path: PathBuf,
    log: Option<fs::File>,
    parser: LogParser,
    activity: Option<SessionActivity>,
    server_address: Option<(String, u16)>,
    pending_since: Option<Instant>,
    last_quick_play: Option<QuickPlayEntry>,
    blocked_quick_play: bool,
    #[cfg(windows)]
    window: Option<process_window::ProcessWindow>,
    #[cfg(any(windows, test))]
    window_title: Option<WindowTitle>,
}

impl SessionTracker {
    pub(crate) fn new(log_path: PathBuf, game_dir: PathBuf) -> Self {
        Self {
            game_dir,
            quick_play_path: log_path.with_extension("quickplay.json"),
            log_path,
            log: None,
            parser: LogParser::default(),
            activity: None,
            server_address: None,
            pending_since: None,
            last_quick_play: None,
            blocked_quick_play: false,
            #[cfg(windows)]
            window: None,
            #[cfg(any(windows, test))]
            window_title: None,
        }
    }

    pub(crate) fn with_process(self, pid: u32, game_version: String) -> Self {
        #[cfg(windows)]
        {
            Self {
                window: Some(process_window::ProcessWindow::new(pid, game_version)),
                ..self
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (pid, game_version);
            self
        }
    }

    pub(crate) fn ready(&self) -> bool {
        self.activity.is_some()
    }

    pub(crate) async fn poll(&mut self) -> Option<SessionActivity> {
        let previous = self.activity.clone();
        if self.log.is_none() {
            self.log = fs::File::open(&self.log_path).await.ok();
        }
        let mut bytes = [0; MAX_LINE];
        let mut remaining = POLL_LOG_LIMIT;
        while remaining > 0 {
            let Some(log) = &mut self.log else { break };
            let max = remaining.min(bytes.len());
            let Ok(count) = log.read(&mut bytes[..max]).await else {
                break;
            };
            if count == 0 {
                break;
            }
            remaining -= count;
            for event in self.parser.feed(&bytes[..count]) {
                self.apply(event).await;
            }
        }
        #[cfg(windows)]
        if let Some(title) = self
            .window
            .as_mut()
            .and_then(process_window::ProcessWindow::poll)
        {
            self.observe_title(title);
        }
        if let Some(entry) = self.read_quick_play().await
            && self.last_quick_play.as_ref() != Some(&entry)
        {
            if self.accepts_quick_play(&entry)
                && let Some(activity) = entry.activity()
            {
                self.pending_since = None;
                self.activity = Some(activity);
            }
            self.last_quick_play = Some(entry);
        }
        if self
            .pending_since
            .is_some_and(|since| since.elapsed() >= CONNECT_TIMEOUT)
        {
            self.pending_since = None;
            self.activity = Some(SessionActivity::MainMenu);
        }
        (self.activity != previous)
            .then(|| self.activity.clone())
            .flatten()
    }

    fn accepts_quick_play(&self, entry: &QuickPlayEntry) -> bool {
        if self.blocked_quick_play {
            return false;
        }
        if let Some(address) = &self.server_address {
            return entry.kind == "multiplayer" && &address_key(&entry.id) == address;
        }
        !matches!(self.activity, Some(SessionActivity::Singleplayer { .. }))
            || entry.kind == "singleplayer"
    }

    #[cfg(any(windows, test))]
    fn observe_title(&mut self, title: WindowTitle) {
        let previous = self.window_title.replace(title);
        match title {
            WindowTitle::Menu if self.activity.is_none() => {
                self.activity = Some(SessionActivity::MainMenu);
            }
            WindowTitle::Menu
                if previous == Some(WindowTitle::Playing)
                    && !matches!(self.activity, Some(SessionActivity::Connecting { .. })) =>
            {
                self.end_session();
            }
            WindowTitle::Playing if previous == Some(WindowTitle::Menu) => {
                self.blocked_quick_play = false;
            }
            _ => {}
        }
    }

    fn end_session(&mut self) {
        self.blocked_quick_play = true;
        self.server_address = None;
        self.pending_since = None;
        if self.activity.is_some() {
            self.activity = Some(SessionActivity::MainMenu);
        }
    }

    async fn apply(&mut self, event: LogEvent) {
        match event {
            LogEvent::Ready if self.activity.is_none() => {
                self.activity = Some(SessionActivity::MainMenu);
            }
            LogEvent::Singleplayer => {
                self.blocked_quick_play = false;
                self.server_address = None;
                self.pending_since = None;
                self.activity = Some(SessionActivity::Singleplayer { world: None });
            }
            LogEvent::World(world)
                if matches!(
                    self.activity,
                    Some(SessionActivity::Singleplayer { world: None })
                ) =>
            {
                self.activity = Some(SessionActivity::Singleplayer { world: Some(world) });
            }
            LogEvent::Connecting(address) => {
                self.blocked_quick_play = false;
                self.pending_since = Some(Instant::now());
                let key = address_key(&address);
                self.server_address = Some(key.clone());
                let game_dir = self.game_dir.clone();
                let server = tokio::task::spawn_blocking(move || {
                    ServerList::load(&game_dir)
                        .ok()
                        .and_then(|list| {
                            list.servers().into_iter().find(|server| {
                                !server.name.trim().is_empty()
                                    && address_key(&server.address) == key
                            })
                        })
                        .map_or(address, |server| server.name)
                })
                .await
                .unwrap_or_else(|_| "服务器".into());
                self.activity = Some(SessionActivity::Connecting { server });
            }
            LogEvent::Joined
                if let Some(SessionActivity::Connecting { server }) = &self.activity =>
            {
                self.pending_since = None;
                self.activity = Some(SessionActivity::Multiplayer {
                    server: server.clone(),
                });
            }
            LogEvent::End => self.end_session(),
            _ => {}
        }
    }

    async fn read_quick_play(&self) -> Option<QuickPlayEntry> {
        let file = fs::File::open(&self.quick_play_path).await.ok()?;
        let mut bytes = Vec::new();
        file.take(QUICK_PLAY_LIMIT + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() as u64 > QUICK_PLAY_LIMIT {
            return None;
        }
        let entries: Vec<QuickPlayEntry> = serde_json::from_slice(&bytes).ok()?;
        entries.into_iter().last()
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowTitle {
    Menu,
    Playing,
}

#[cfg(any(windows, test))]
fn parse_window_title(title: &str, game_version: &str) -> Option<WindowTitle> {
    let remainder = title
        .strip_prefix("Minecraft ")
        .or_else(|| title.strip_prefix("Minecraft* "))?
        .strip_prefix(game_version)?;
    if remainder.is_empty() {
        Some(WindowTitle::Menu)
    } else if remainder
        .strip_prefix(" - ")
        .is_some_and(|mode| !mode.is_empty())
    {
        Some(WindowTitle::Playing)
    } else {
        None
    }
}

#[cfg(windows)]
mod process_window {
    use windows_sys::{
        Win32::{
            Foundation::{HWND, LPARAM},
            UI::WindowsAndMessaging::{
                EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
            },
        },
        core::BOOL,
    };

    use super::{WindowTitle, parse_window_title};

    pub(super) struct ProcessWindow {
        pid: u32,
        game_version: String,
        // Keep the numeric HWND so the tracker can move between threads.
        handle: usize,
    }

    impl ProcessWindow {
        pub(super) fn new(pid: u32, game_version: String) -> Self {
            Self {
                pid,
                game_version,
                handle: 0,
            }
        }

        pub(super) fn poll(&mut self) -> Option<WindowTitle> {
            if let Some(title) = self.read_title(self.handle as HWND) {
                return Some(title);
            }
            self.handle = 0;
            // EnumWindows calls the callback synchronously while self is exclusively borrowed.
            unsafe { EnumWindows(Some(Self::find_window), self as *mut Self as LPARAM) };
            self.read_title(self.handle as HWND)
        }

        unsafe extern "system" fn find_window(handle: HWND, context: LPARAM) -> BOOL {
            let search = unsafe { &mut *(context as *mut Self) };
            if search.read_title(handle).is_none() {
                return 1;
            }
            search.handle = handle as usize;
            0
        }

        fn read_title(&self, handle: HWND) -> Option<WindowTitle> {
            let mut pid = 0;
            if handle.is_null()
                || unsafe { GetWindowThreadProcessId(handle, &mut pid) } == 0
                || pid != self.pid
                || unsafe { IsWindowVisible(handle) } == 0
            {
                return None;
            }
            let mut buffer = [0u16; 512];
            let len = unsafe { GetWindowTextW(handle, buffer.as_mut_ptr(), buffer.len() as i32) };
            if len <= 0 || len as usize >= buffer.len() - 1 {
                return None;
            }
            let title = String::from_utf16(&buffer[..len as usize]).ok()?;
            parse_window_title(&title, &self.game_version)
        }
    }
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct QuickPlayEntry {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    name: String,
    last_played_time: String,
}

impl QuickPlayEntry {
    fn activity(&self) -> Option<SessionActivity> {
        let name = visible_name(&self.name).or_else(|| visible_name(&self.id));
        match self.kind.as_str() {
            "singleplayer" => Some(SessionActivity::Singleplayer { world: name }),
            "multiplayer" | "realms" => name.map(|server| SessionActivity::Multiplayer { server }),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LogEvent {
    Ready,
    Singleplayer,
    World(String),
    Connecting(String),
    Joined,
    End,
}

#[derive(Default)]
struct LogParser {
    line: Vec<u8>,
    overflow: bool,
    thread: Option<String>,
}

impl LogParser {
    fn feed(&mut self, bytes: &[u8]) -> Vec<LogEvent> {
        let mut events = Vec::new();
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            if !self.overflow && self.line.len() + part.len() <= MAX_LINE {
                self.line.extend_from_slice(part);
            } else {
                self.overflow = true;
            }
            if part.ends_with(b"\n") {
                if !self.overflow {
                    let line = String::from_utf8_lossy(&self.line);
                    events.extend(parse_line(line.trim(), &mut self.thread));
                }
                self.overflow = false;
                self.line.clear();
            }
        }
        events
    }
}

fn parse_line(line: &str, xml_thread: &mut Option<String>) -> Option<LogEvent> {
    if line.starts_with("<log4j:Event ") {
        *xml_thread = line
            .split_once(" thread=\"")
            .and_then(|(_, after)| after.split_once('"'))
            .map(|(thread, _)| thread.to_owned());
        return None;
    }
    if line == "</log4j:Event>" {
        *xml_thread = None;
        return None;
    }
    let (thread, message) = if let Some((_, message)) = line.split_once("<log4j:Message><![CDATA[")
    {
        (
            xml_thread.as_deref()?,
            message.split_once("]]></log4j:Message>")?.0,
        )
    } else if line.starts_with('[') {
        let (header, message) = line.split_once("]: ")?;
        let thread = header.rsplit_once('[')?.1.split('/').next()?;
        (thread, message)
    } else {
        return None;
    };
    let client_thread = matches!(thread, "Render thread" | "Client thread" | "main" | "INFO");
    let server_thread = matches!(thread, "Server thread" | "Server console handler" | "INFO");
    if client_thread && matches!(message, "Sound engine started" | "SoundSystem initialized") {
        return Some(LogEvent::Ready);
    }
    if server_thread
        && (message.starts_with("Starting integrated minecraft server version ")
            || message.starts_with("Starting integrated Minecraft server version "))
    {
        return Some(LogEvent::Singleplayer);
    }
    if server_thread && message == "Stopping server" {
        return Some(LogEvent::End);
    }
    if server_thread
        && let Some(world) = message
            .strip_prefix("Saving chunks for level '")
            .and_then(|world| world.rsplit_once("'/"))
            .and_then(|(name, _)| visible_name(name))
    {
        return Some(LogEvent::World(world));
    }
    if client_thread
        && let Some(address) = message
            .strip_prefix("Connecting to ")
            .and_then(connect_address)
    {
        return Some(LogEvent::Connecting(address));
    }
    if client_thread
        && (message.starts_with("Client disconnected with reason:")
            || message.starts_with("Lost connection to server")
            || message.starts_with("Failed to connect to server")
            || message == "Stopping!")
        || thread.starts_with("Server Connector") && message == "Couldn't connect to server"
    {
        return Some(LogEvent::End);
    }
    if client_thread
        && message
            .strip_prefix("Loaded ")
            .and_then(|message| message.strip_suffix(" advancements"))
            .is_some_and(|count| count.parse::<u32>().is_ok())
    {
        return Some(LogEvent::Joined);
    }
    None
}

fn connect_address(message: &str) -> Option<String> {
    let (host, port) = message.rsplit_once(", ")?;
    let port = port.parse::<u16>().ok()?;
    let host = host.trim();
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    if host.contains(':') && !host.starts_with('[') {
        Some(format!("[{host}]:{port}"))
    } else if port == DEFAULT_PORT {
        Some(host.to_owned())
    } else {
        Some(format!("{host}:{port}"))
    }
}

fn address_key(address: &str) -> (String, u16) {
    let address = address.trim();
    let (host, port) =
        if let Some((host, rest)) = address.strip_prefix('[').and_then(|s| s.split_once(']')) {
            (
                host,
                rest.strip_prefix(':')
                    .and_then(|port| port.parse().ok())
                    .unwrap_or(DEFAULT_PORT),
            )
        } else if address.parse::<Ipv6Addr>().is_ok() {
            (address, DEFAULT_PORT)
        } else {
            address
                .rsplit_once(':')
                .and_then(|(host, port)| Some((host, port.parse().ok()?)))
                .unwrap_or((address, DEFAULT_PORT))
        };
    let host = host.parse::<Ipv6Addr>().map_or_else(
        |_| host.trim_end_matches('.').to_ascii_lowercase(),
        |ip| ip.to_string(),
    );
    (host, port)
}

fn visible_name(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(name.chars().filter(|c| !c.is_control()).take(128).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xml_logs_and_partial_utf8_lines() {
        let mut parser = LogParser::default();
        assert!(parser.feed(b"  <log4j:Event logger=\"net.minecraft.server.MinecraftServer\" timestamp=\"1\" level=\"INFO\" thread=\"Server thread\">\r\n").is_empty());
        let line = "    <log4j:Message><![CDATA[Saving chunks for level '测试'/minecraft:overworld]]></log4j:Message>\r\n  </log4j:Event>\r\n";
        let cut = line.find('测').unwrap() + 1;
        assert!(parser.feed(&line.as_bytes()[..cut]).is_empty());
        assert_eq!(
            parser.feed(&line.as_bytes()[cut..]),
            [LogEvent::World("测试".into())]
        );
    }

    #[test]
    fn parses_plain_game_events_and_ignores_chat_and_server_pings() {
        let mut parser = LogParser::default();
        let output = concat!(
            "[19:19:16] [Render thread/INFO]: Sound engine started\n",
            "[19:19:44] [Server Pinger #0/ERROR]: Can't ping localhost\n",
            "[19:19:46] [Render thread/INFO]: [CHAT] Client disconnected with reason: test\n",
            "[19:19:59] [Render thread/INFO]: Connecting to example.net, 25565\n",
            "[19:20:01] [Render thread/INFO]: Loaded 100 advancements\n",
            "[19:20:05] [Render thread/WARN]: Client disconnected with reason: test\n",
            "[19:21:00] [Server thread/INFO]: Starting integrated minecraft server version 26.3\n",
            "[19:21:09] [Server thread/INFO]: Stopping server\n",
        );
        assert_eq!(
            parser.feed(output.as_bytes()),
            [
                LogEvent::Ready,
                LogEvent::Connecting("example.net".into()),
                LogEvent::Joined,
                LogEvent::End,
                LogEvent::Singleplayer,
                LogEvent::End
            ]
        );
    }

    #[test]
    fn normalizes_server_addresses_and_reads_game_names() {
        assert_eq!(
            address_key("Example.net.:25565"),
            address_key("example.NET")
        );
        assert_eq!(address_key("[2607:0:0:0::1]:25565"), address_key("2607::1"));
        assert_ne!(address_key("example.net"), address_key("example.net:25566"));
        let data = r#"[{"type":"singleplayer","id":"New World","name":"测试存档","lastPlayedTime":"2026-12-05T09:00:00Z","gamemode":"survival"}]"#;
        let entries: Vec<QuickPlayEntry> = serde_json::from_str(data).unwrap();
        assert_eq!(
            entries[0].activity(),
            Some(SessionActivity::Singleplayer {
                world: Some("测试存档".into())
            })
        );
    }

    #[test]
    fn recognizes_vanilla_window_titles_without_requiring_a_specific_language() {
        assert_eq!(
            parse_window_title("Minecraft 26.3", "26.3"),
            Some(WindowTitle::Menu)
        );
        assert_eq!(
            parse_window_title("Minecraft* 26.3", "26.3"),
            Some(WindowTitle::Menu)
        );
        assert_eq!(
            parse_window_title("Minecraft 26.3 - 多人游戏（第三方服务器）", "26.3"),
            Some(WindowTitle::Playing)
        );
        assert_eq!(
            parse_window_title("Minecraft 26.3 - Multiplayer (3rd-party Server)", "26.3"),
            Some(WindowTitle::Playing)
        );
        assert_eq!(parse_window_title("Minecraft 26.3.1", "26.3"), None);
        assert_eq!(parse_window_title("Minecraft 26.3 Launcher", "26.3"), None);
        assert_eq!(parse_window_title("Minecraft 26.3 - ", "26.3"), None);
    }

    #[test]
    fn returns_to_menu_only_after_a_playing_title_and_preserves_pending_connection() {
        let mut tracker = SessionTracker::new("lcl.log".into(), "game".into());
        tracker.observe_title(WindowTitle::Menu);
        assert!(tracker.ready());
        tracker.activity = Some(SessionActivity::Multiplayer {
            server: "Server".into(),
        });
        tracker.observe_title(WindowTitle::Menu);
        assert!(matches!(
            tracker.activity,
            Some(SessionActivity::Multiplayer { .. })
        ));
        tracker.observe_title(WindowTitle::Playing);
        tracker.observe_title(WindowTitle::Menu);
        assert_eq!(tracker.activity, Some(SessionActivity::MainMenu));
        assert!(tracker.blocked_quick_play);
        tracker.observe_title(WindowTitle::Playing);
        assert!(!tracker.blocked_quick_play);

        tracker.activity = Some(SessionActivity::Connecting {
            server: "New Server".into(),
        });
        tracker.observe_title(WindowTitle::Menu);
        assert!(matches!(
            tracker.activity,
            Some(SessionActivity::Connecting { .. })
        ));
    }

    #[test]
    fn tracks_sessions_through_logs_and_quick_play() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("lcl-session-test-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let temp = TestDirectory(root);
        let log_path = temp.0.join("lcl.log");
        let quick_play_path = log_path.with_extension("quickplay.json");
        let mut tracker = SessionTracker::new(log_path.clone(), temp.0.clone());
        let mut log = std::fs::OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(log_path)?;

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                use std::io::Write;

                assert!(!tracker.ready());
                assert_eq!(tracker.poll().await, None);
                writeln!(log, "[Render thread/INFO]: Sound engine started")?;
                assert_eq!(tracker.poll().await, Some(SessionActivity::MainMenu));
                assert!(tracker.ready());
                assert_eq!(tracker.poll().await, None);

                writeln!(log, "[Server thread/INFO]: Starting integrated Minecraft server version 26.3")?;
                fs::write(&quick_play_path, r#"[{"type":"singleplayer","id":"save","name":"Test World","lastPlayedTime":"2026-12-05T09:00:00Z","gamemode":"survival"}]"#).await?;
                assert_eq!(tracker.poll().await, Some(SessionActivity::Singleplayer { world: Some("Test World".into()) }));
                writeln!(log, "[Server thread/INFO]: Stopping server")?;
                writeln!(log, "[Render thread/INFO]: Connecting to current.example, 25565")?;
                assert_eq!(tracker.poll().await, Some(SessionActivity::Connecting { server: "current.example".into() }));

                fs::write(&quick_play_path, r#"[{"type":"multiplayer","id":"previous.example","name":"Old Server","lastPlayedTime":"2026-12-05T09:01:00Z","gamemode":"survival"}]"#).await?;
                assert_eq!(tracker.poll().await, None);
                fs::write(&quick_play_path, r#"[{"type":"multiplayer","id":"CURRENT.EXAMPLE:25565","name":"Current Server","lastPlayedTime":"2026-12-05T09:02:00Z","gamemode":"survival"}]"#).await?;
                assert_eq!(tracker.poll().await, Some(SessionActivity::Multiplayer { server: "Current Server".into() }));
                writeln!(log, "[Render thread/WARN]: Client disconnected with reason: connection closed")?;
                assert_eq!(tracker.poll().await, Some(SessionActivity::MainMenu));
                assert_eq!(tracker.poll().await, None);
                Ok(())
            })
    }
}
