use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

use crate::startup::is_redirected;

pub(crate) const RESOURCE_TRASH: &str = ".lcl-resource-trash";

pub(crate) fn resolve_directory(
    root: &Path,
    relative: &Path,
    create: bool,
) -> Result<Option<PathBuf>> {
    let root = match fs::canonicalize(root) {
        Ok(root) => root,
        Err(error) if error.kind() == ErrorKind::NotFound && !create => return Ok(None),
        Err(error) => return Err(error).context("读取游戏目录"),
    };
    ensure!(root.is_dir(), "游戏路径不是文件夹");
    let mut directory = root;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            bail!("无效的资源路径");
        };
        directory.push(name);
        if create {
            match fs::create_dir(&directory) {
                Ok(()) => continue,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("创建 {}", directory.display()));
                }
            }
        }
        match fs::symlink_metadata(&directory) {
            Ok(metadata) if metadata.is_dir() && !is_redirected(&metadata) => {}
            Err(error) if error.kind() == ErrorKind::NotFound && !create => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("读取 {}", directory.display()));
            }
            Ok(_) => bail!("无法使用资源目录 {}", directory.display()),
        }
    }
    Ok(Some(directory))
}
