#[cfg(windows)]
pub(crate) use windows_recycle::recycle_directory;

#[cfg(not(windows))]
pub(crate) fn recycle_directory(_: &std::path::Path) -> anyhow::Result<()> {
    anyhow::bail!("当前系统不支持将实例移入 Windows 回收站")
}

#[cfg(windows)]
mod windows_recycle {
    use std::{
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::{Component, Path, PathBuf, Prefix},
    };

    use anyhow::{Context, Result, ensure};
    use windows::{
        Win32::{
            System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            UI::Shell::{
                BHID_Transfer, FOLDERID_RecycleBinFolder, IShellItem, ITransferSource,
                KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem,
            },
        },
        core::PCWSTR,
    };

    pub(crate) fn recycle_directory(path: &Path) -> Result<()> {
        ensure!(path.is_absolute(), "回收站要求使用绝对路径");
        let mut wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
        ensure!(!wide.contains(&0), "实例目录名称包含无效字符");
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            let verbatim = match prefix.kind() {
                Prefix::VerbatimDisk(_) => {
                    wide.drain(..4);
                    true
                }
                Prefix::VerbatimUNC(..) => {
                    wide.splice(..8, [b'\\' as u16, b'\\' as u16]);
                    true
                }
                _ => false,
            };
            if verbatim {
                // The Shell rejects the verbatim prefix. Verify its removal keeps the same path.
                let parsed_path = PathBuf::from(OsString::from_wide(&wide));
                ensure!(
                    parsed_path
                        .canonicalize()
                        .context("Windows 无法识别实例目录")?
                        == path,
                    "Windows 无法安全识别实例目录"
                );
            }
        }
        wide.push(0);

        let _apartment = ComApartment::enter()?;
        // Keep the Shell interfaces and path buffer alive on this COM apartment.
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
                .context("Windows 无法识别实例目录")?;
            let parent = item.GetParent().context("Windows 无法识别实例的父目录")?;
            let transfer: ITransferSource = parent
                .BindToHandler(None, &BHID_Transfer)
                .context("实例所在位置无法进行回收操作")?;
            let recycle_bin: IShellItem =
                SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
                    .context("无法打开 Windows 回收站")?;
            transfer
                .RecycleItem(&item, &recycle_bin, 0)
                .context("Windows 无法将实例移入回收站")?;
        }
        Ok(())
    }

    struct ComApartment;

    impl ComApartment {
        fn enter() -> Result<Self> {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
                .ok()
                .context("无法初始化 Windows 文件操作服务")?;
            Ok(Self)
        }
    }

    impl Drop for ComApartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
}
