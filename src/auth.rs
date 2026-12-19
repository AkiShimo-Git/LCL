use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use minecraft_auth::{Error as UpstreamError, java::JavaAuthManager};
use reqwest::{Client, Response, StatusCode, Url, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep, timeout_at};

const DEVICE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const SCOPE: &str = "XboxLive.signin offline_access";
const XBOX_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MINECRAFT_TOKEN_URL: &str =
    "https://api.minecraftservices.com/authentication/login_with_xbox";
const MINECRAFT_PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
static ACCOUNT_OPERATION: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Account {
    pub name: String,
    #[serde(rename = "id")]
    pub uuid: String,
}

#[derive(Clone, PartialEq)]
pub struct DeviceLogin {
    pub user_code: String,
    pub verification_url: String,
}

pub struct Session {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
    pub xuid: String,
    pub client_id: String,
}

#[derive(Deserialize, Serialize)]
struct SavedAccount {
    account: Account,
    #[serde(flatten)]
    credentials: SavedCredentials,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum SavedCredentials {
    Upstream { upstream: Value },
    Registered(RegisteredCredentials),
}

#[derive(Deserialize, Serialize)]
struct RegisteredCredentials {
    client_id: String,
    refresh_token: String,
    minecraft: MinecraftSession,
}

#[derive(Deserialize, Serialize)]
struct MinecraftSession {
    access_token: String,
    xuid: String,
    expires_at: u64,
}

#[derive(Deserialize)]
struct DeviceResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    interval: u64,
    expires_in: u64,
}

#[derive(Deserialize)]
struct MicrosoftToken {
    access_token: String,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
    #[serde(default)]
    error_codes: Vec<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct XboxToken {
    token: String,
    display_claims: DisplayClaims,
}

#[derive(Deserialize)]
struct DisplayClaims {
    xui: Vec<XboxIdentity>,
}

#[derive(Deserialize)]
struct XboxIdentity {
    uhs: String,
    #[serde(default)]
    xid: String,
}

#[derive(Deserialize)]
struct MinecraftToken {
    access_token: String,
    expires_in: u64,
}

fn registered_client_id() -> Result<Option<String>> {
    let value = std::env::var("LCL_MICROSOFT_CLIENT_ID")
        .ok()
        .or_else(|| option_env!("LCL_MICROSOFT_CLIENT_ID").map(str::to_owned))
        .map(|value| value.trim().to_owned());
    if let Some(value) = &value {
        ensure!(
            value.len() == 36
                && value.bytes().enumerate().all(|(i, byte)| match i {
                    8 | 13 | 18 | 23 => byte == b'-',
                    _ => byte.is_ascii_hexdigit(),
                }),
            "LCL_MICROSOFT_CLIENT_ID 必须是应用程序（客户端）ID"
        );
    }
    Ok(value)
}

pub fn load_account(root: &Path) -> Result<Option<Account>> {
    Ok(read_saved(root)?.map(|saved| saved.account))
}

pub async fn login(root: &Path, on_code: impl FnOnce(DeviceLogin)) -> Result<Account> {
    let _operation = ACCOUNT_OPERATION.lock().await;
    let client = http_client()?;
    let saved = if let Some(id) = registered_client_id()? {
        login_registered(&client, id, on_code).await?
    } else {
        login_upstream(client, on_code).await?
    };
    write_saved(root, &saved)?;
    Ok(saved.account)
}

async fn login_upstream(client: Client, on_code: impl FnOnce(DeviceLogin)) -> Result<SavedAccount> {
    let mut code_error = None;
    let manager = JavaAuthManager::builder(client)
        .login_device_code(|code| {
            match device_login(code.user_code.clone(), &code.direct_verification_uri()) {
                Ok(code) => on_code(code),
                Err(error) => code_error = Some(error),
            }
        })
        .await;
    if let Some(error) = code_error {
        return Err(error);
    }
    let manager = manager.map_err(upstream_error)?;
    let profile = manager.profile().await.map_err(upstream_error)?;
    Ok(SavedAccount {
        account: Account {
            name: profile.name,
            uuid: profile.id.simple().to_string(),
        },
        credentials: SavedCredentials::Upstream {
            upstream: manager.to_json().await.map_err(upstream_error)?,
        },
    })
}

async fn login_registered(
    client: &Client,
    client_id: String,
    on_code: impl FnOnce(DeviceLogin),
) -> Result<SavedAccount> {
    let response = client
        .post(DEVICE_URL)
        .form(&[("client_id", client_id.as_str()), ("scope", SCOPE)])
        .send()
        .await
        .context("无法连接微软登录服务")?;
    let device: DeviceResponse = read_microsoft(response).await?;
    let deadline = Instant::now() + Duration::from_secs(device.expires_in.min(1800));
    on_code(device_login(device.user_code, &device.verification_uri)?);
    let token = timeout_at(
        deadline,
        poll_microsoft(client, &client_id, &device.device_code, device.interval),
    )
    .await
    .context("登录验证码已过期，请重新登录")??;
    let refresh_token = token
        .refresh_token
        .context("微软没有返回可续期的登录会话")?;
    let (account, minecraft) = minecraft_session(client, &token.access_token).await?;
    Ok(SavedAccount {
        account,
        credentials: SavedCredentials::Registered(RegisteredCredentials {
            client_id,
            refresh_token,
            minecraft,
        }),
    })
}

fn device_login(user_code: String, verification_uri: &str) -> Result<DeviceLogin> {
    let verification_url = Url::parse(verification_uri).context("微软返回了无效的登录地址")?;
    ensure!(
        verification_url.scheme() == "https"
            && verification_url.host_str().is_some_and(|host| {
                host == "microsoft.com"
                    || host.ends_with(".microsoft.com")
                    || host == "microsoftonline.com"
                    || host.ends_with(".microsoftonline.com")
            }),
        "微软返回了无效的登录地址"
    );
    Ok(DeviceLogin {
        user_code,
        verification_url: verification_url.into(),
    })
}

pub async fn launch_session(root: &Path) -> Result<Option<Session>> {
    let _operation = ACCOUNT_OPERATION.lock().await;
    let Some(mut saved) = read_saved(root)? else {
        return Ok(None);
    };
    let (session, updated) = match &mut saved.credentials {
        SavedCredentials::Upstream { upstream } => {
            let manager = JavaAuthManager::from_json(http_client()?, upstream)
                .context("无法读取已保存的微软登录会话")?;
            let session = manager.launch_session().await;
            let refreshed = manager.to_json().await.map_err(upstream_error)?;
            let changed = *upstream != refreshed;
            *upstream = refreshed;
            (
                session
                    .map(|session| Session {
                        name: session.player_name,
                        uuid: session.player_uuid.simple().to_string(),
                        access_token: session.access_token,
                        xuid: String::new(),
                        client_id: manager.application_config().client_id.clone(),
                    })
                    .map_err(upstream_error),
                changed,
            )
        }
        SavedCredentials::Registered(credentials) => {
            let expired = credentials.minecraft.expires_at <= unix_time()?.saturating_add(120);
            let result = if expired {
                refresh_registered(&mut saved.account, credentials).await
            } else {
                Ok(())
            };
            (
                result.map(|()| Session {
                    name: saved.account.name.clone(),
                    uuid: saved.account.uuid.clone(),
                    access_token: credentials.minecraft.access_token.clone(),
                    xuid: credentials.minecraft.xuid.clone(),
                    client_id: credentials.client_id.clone(),
                }),
                expired,
            )
        }
    };
    if updated {
        write_saved(root, &saved)?;
    }
    session.map(Some)
}

async fn refresh_registered(
    account: &mut Account,
    credentials: &mut RegisteredCredentials,
) -> Result<()> {
    let client = http_client()?;
    let response = client
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", credentials.client_id.as_str()),
            ("refresh_token", credentials.refresh_token.as_str()),
            ("scope", SCOPE),
        ])
        .send()
        .await
        .context("无法连接微软登录服务")?;
    let token: MicrosoftToken = read_microsoft(response).await?;
    if let Some(refresh_token) = token.refresh_token {
        credentials.refresh_token = refresh_token;
    }
    (*account, credentials.minecraft) = minecraft_session(&client, &token.access_token).await?;
    Ok(())
}

fn upstream_error(error: UpstreamError) -> anyhow::Error {
    match error {
        UpstreamError::ProfileNotFound => anyhow!(
            "此微软账户没有 Minecraft Java 版玩家档案，请在 Minecraft 官网检查游戏授权并创建档案"
        ),
        UpstreamError::DeviceCodeTimedOut => anyhow!("登录验证码已过期，请重新登录"),
        UpstreamError::Cancelled => anyhow!("你取消了微软登录"),
        UpstreamError::InvalidState(_) => anyhow!("微软登录会话已失效，请重新登录"),
        UpstreamError::Msa { status, error, .. } => microsoft_error(
            status,
            Some(OAuthError {
                error,
                error_codes: Vec::new(),
            }),
        ),
        UpstreamError::Xbl {
            status, error_code, ..
        } => xbox_error(status, Some(error_code)),
        UpstreamError::Http(error) => anyhow!(error).context("无法完成微软登录"),
        UpstreamError::MinecraftServices { status, .. } => {
            anyhow!("Minecraft 登录失败（HTTP {status}）")
        }
        _ => anyhow!("微软或 Minecraft 登录服务返回了无法处理的响应"),
    }
}

pub fn logout(root: &Path) -> Result<()> {
    let _operation = ACCOUNT_OPERATION
        .try_lock()
        .map_err(|_| anyhow!("登录操作仍在进行"))?;
    match fs::remove_file(account_file(root)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("无法删除本地登录会话"),
    }
}

fn http_client() -> Result<Client> {
    let builder = Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(Policy::none());
    #[cfg(target_os = "android")]
    let builder = builder.use_preconfigured_tls(crate::android_tls()?);
    builder.build().context("无法初始化登录网络连接")
}

async fn poll_microsoft(
    client: &Client,
    client_id: &str,
    device_code: &str,
    interval: u64,
) -> Result<MicrosoftToken> {
    let mut interval = Duration::from_secs(interval.max(1));
    loop {
        sleep(interval).await;
        let response = client
            .post(TOKEN_URL)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client_id),
                ("device_code", device_code),
            ])
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) if error.is_timeout() => {
                interval = interval.saturating_mul(2);
                continue;
            }
            Err(error) => return Err(error).context("无法连接微软登录服务"),
        };
        let status = response.status();
        if status.is_success() {
            return response.json().await.context("微软返回了无效的登录会话");
        }
        let error = response.json::<OAuthError>().await.ok();
        match error.as_ref().map(|value| value.error.as_str()) {
            Some("authorization_pending") => continue,
            Some("slow_down") => interval = interval.saturating_add(Duration::from_secs(5)),
            _ => return Err(microsoft_error(status, error)),
        }
    }
}

async fn read_microsoft<T: DeserializeOwned>(response: Response) -> Result<T> {
    let status = response.status();
    if status.is_success() {
        return response.json().await.context("微软登录响应格式有误");
    }
    let error = response.json::<OAuthError>().await.ok();
    Err(microsoft_error(status, error))
}

fn microsoft_error(status: StatusCode, error: Option<OAuthError>) -> anyhow::Error {
    let Some(error) = error else {
        return anyhow!("微软登录失败（HTTP {status}）");
    };
    match error.error.as_str() {
        "authorization_declined" | "access_denied" => anyhow!("你取消了微软登录"),
        "expired_token" => anyhow!("登录验证码已过期，请重新登录"),
        "invalid_grant" | "interaction_required" => anyhow!("微软登录会话已失效，请重新登录"),
        "invalid_client" | "unauthorized_client" | "invalid_scope" => {
            anyhow!("微软应用配置有误，请检查应用 ID、个人账户及公共客户端设置")
        }
        _ => match error.error_codes.first() {
            Some(code) => anyhow!("微软登录失败（AADSTS{code}）"),
            None => anyhow!("微软登录失败（HTTP {status}）"),
        },
    }
}

async fn minecraft_session(
    client: &Client,
    microsoft_token: &str,
) -> Result<(Account, MinecraftSession)> {
    let user_response = client
        .post(XBOX_URL)
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={microsoft_token}"),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        }))
        .send()
        .await
        .context("无法连接 Xbox 登录服务")?;
    let user_token = read_xbox(user_response).await?;
    let xsts_response = client
        .post(XSTS_URL)
        .json(&json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [user_token.token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT",
        }))
        .send()
        .await
        .context("无法连接 Xbox 授权服务")?;
    let xsts = read_xbox(xsts_response).await?;
    let identity = xsts
        .display_claims
        .xui
        .first()
        .context("Xbox 没有返回玩家身份")?;
    let xuid = identity.xid.clone();
    let response = client
        .post(MINECRAFT_TOKEN_URL)
        .json(&json!({ "identityToken": format!("XBL3.0 x={};{}", identity.uhs, xsts.token) }))
        .send()
        .await
        .context("无法连接 Minecraft 登录服务")?;
    if response.status() == StatusCode::FORBIDDEN {
        bail!("Minecraft 拒绝了此应用的登录请求，请确认应用 ID 已获 Mojang 批准");
    }
    let token: MinecraftToken = response
        .error_for_status()
        .context("Minecraft 登录失败")?
        .json()
        .await
        .context("Minecraft 登录响应格式有误")?;
    let expires_at = unix_time()?.saturating_add(token.expires_in);
    let profile = client
        .get(MINECRAFT_PROFILE_URL)
        .bearer_auth(&token.access_token)
        .send()
        .await
        .context("无法连接 Minecraft 玩家资料服务")?;
    if profile.status() == StatusCode::NOT_FOUND {
        bail!(
            "此微软账户没有 Minecraft Java 版玩家档案，请在 Minecraft 官网检查游戏授权并创建档案"
        );
    }
    let mut account: Account = profile
        .error_for_status()
        .context("无法获取 Minecraft 玩家资料")?
        .json()
        .await
        .context("Minecraft 玩家资料格式有误")?;
    account.uuid.retain(|character| character != '-');
    ensure!(
        account.uuid.len() == 32 && account.uuid.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Minecraft 返回了无效的玩家 UUID"
    );
    let minecraft = MinecraftSession {
        access_token: token.access_token,
        xuid,
        expires_at,
    };
    Ok((account, minecraft))
}

async fn read_xbox(response: Response) -> Result<XboxToken> {
    let status = response.status();
    if status.is_success() {
        return response.json().await.context("Xbox 登录响应格式有误");
    }
    let error = response.json::<serde_json::Value>().await.ok();
    Err(xbox_error(
        status,
        error.as_ref().and_then(|value| value["XErr"].as_u64()),
    ))
}

fn xbox_error(status: StatusCode, code: Option<u64>) -> anyhow::Error {
    match code {
        Some(2148916233) => anyhow!("此微软账户还没有 Xbox 个人资料，请先访问 Xbox 官网创建"),
        Some(2148916235) => anyhow!("当前账户所在地区不支持 Xbox Live"),
        Some(2148916236 | 2148916237) => anyhow!("需要先到 Xbox 完成年龄验证"),
        Some(2148916238) => anyhow!("需要监护人在微软家庭设置中授权此账户使用 Xbox"),
        Some(code) => anyhow!("Xbox 登录失败（XErr {code}）"),
        None => anyhow!("Xbox 登录失败（HTTP {status}）"),
    }
}

fn unix_time() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("系统时间无效")?
        .as_secs())
}

fn account_file(root: &Path) -> PathBuf {
    root.join("microsoft-session.dat")
}

fn session_path_redirected(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn check_session_directory(root: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(root).context("无法检查本地登录会话目录")?;
    ensure!(
        metadata.is_dir() && !session_path_redirected(&metadata),
        "登录会话目录必须是普通目录，请移除链接后重试"
    );
    Ok(())
}

fn check_session_file(metadata: &fs::Metadata) -> Result<()> {
    ensure!(
        metadata.is_file() && !session_path_redirected(metadata),
        "登录会话必须是普通文件，请移除链接后重试"
    );
    Ok(())
}

fn existing_session_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            check_session_file(&metadata)?;
            Ok(true)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).context("无法检查本地登录会话"),
    }
}

fn read_saved(root: &Path) -> Result<Option<SavedAccount>> {
    match fs::symlink_metadata(root) {
        Ok(_) => check_session_directory(root)?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("无法检查本地登录会话目录"),
    }
    let path = account_file(root);
    if !existing_session_file(&path)? {
        return Ok(None);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("无法读取本地登录会话"),
    };
    check_session_file(&file.metadata().context("无法检查本地登录会话")?)?;
    let mut encrypted = Vec::new();
    file.read_to_end(&mut encrypted)
        .context("无法读取本地登录会话")?;
    Ok(Some(
        serde_json::from_slice(&dpapi(&encrypted, false)?).context("已保存的微软会话格式有误")?,
    ))
}

fn write_saved(root: &Path, saved: &SavedAccount) -> Result<()> {
    let encrypted = dpapi(&serde_json::to_vec(saved)?, true)?;
    match fs::symlink_metadata(root) {
        Ok(_) => (),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(root).context("无法创建本地登录会话目录")?;
        }
        Err(error) => return Err(error).context("无法检查本地登录会话目录"),
    }
    check_session_directory(root)?;
    let destination = account_file(root);
    existing_session_file(&destination)?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let pending = root.join(format!(
        ".microsoft-session-{}-{timestamp}.tmp",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&pending)
        .context("无法创建本地登录会话文件")?;
    let result = (|| -> Result<()> {
        check_session_directory(root)?;
        existing_session_file(&destination)?;
        file.write_all(&encrypted)?;
        file.sync_all()?;
        drop(file);
        check_session_directory(root)?;
        existing_session_file(&destination)?;
        fs::rename(&pending, &destination)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&pending);
    }
    result.context("无法保存本地登录会话")
}

#[cfg(windows)]
// 默认用户作用域保持旧会话兼容，同一 Windows 用户的进程仍能调用 DPAPI 解密。
fn dpapi(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len())?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // The input is borrowed for the call. DPAPI allocates the output and requires LocalFree.
    let success = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if success == 0 {
        return Err(std::io::Error::last_os_error()).context("Windows 无法处理已加密的登录会话");
    }
    let result = unsafe {
        let result = if output.cbData == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
        };
        LocalFree(output.pbData.cast());
        result
    };
    Ok(result)
}

#[cfg(target_os = "android")]
fn dpapi(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    crate::android_crypt(bytes, encrypt)
}

#[cfg(not(any(windows, target_os = "android")))]
fn dpapi(_bytes: &[u8], _encrypt: bool) -> Result<Vec<u8>> {
    bail!("此版本的登录会话存储需要 Windows")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_directory() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "lcl-auth-test-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        directory
    }

    #[cfg(windows)]
    fn saved_account() -> SavedAccount {
        SavedAccount {
            account: Account {
                name: "Fixture".to_owned(),
                uuid: "0123456789abcdef0123456789abcdef".to_owned(),
            },
            credentials: SavedCredentials::Upstream {
                upstream: json!({"fixture": "offline-test"}),
            },
        }
    }

    #[test]
    fn missing_saved_session_returns_none() {
        let directory = temp_directory();
        assert!(read_saved(&directory).unwrap().is_none());
        fs::remove_dir(&directory).unwrap();
        assert!(read_saved(&directory).unwrap().is_none());
    }

    #[test]
    fn session_paths_accept_regular_files_and_directories() {
        let directory = temp_directory();
        check_session_directory(&directory).unwrap();
        let path = account_file(&directory);
        fs::write(&path, b"fixture").unwrap();
        assert!(existing_session_file(&path).unwrap());
        assert!(check_session_directory(&path).is_err());
        assert!(check_session_file(&fs::symlink_metadata(&directory).unwrap()).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn saved_session_round_trips_and_leaves_no_temporary_files() {
        let directory = temp_directory();
        let saved = saved_account();
        write_saved(&directory, &saved).unwrap();
        let loaded = read_saved(&directory).unwrap().unwrap();
        assert_eq!(loaded.account, saved.account);
        assert!(serde_json::to_vec(&loaded).unwrap() == serde_json::to_vec(&saved).unwrap());
        write_saved(&directory, &saved).unwrap();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        fs::remove_file(account_file(&directory)).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn failed_session_replacement_cleans_temporary_file() {
        use std::os::windows::fs::OpenOptionsExt;

        let directory = temp_directory();
        let saved = saved_account();
        write_saved(&directory, &saved).unwrap();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ excludes replacement while this handle is held.
            .open(account_file(&directory))
            .unwrap();
        assert!(write_saved(&directory, &saved).is_err());
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        assert_eq!(
            read_saved(&directory).unwrap().unwrap().account,
            saved.account
        );
        drop(locked);
        fs::remove_file(account_file(&directory)).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn session_paths_reject_symbolic_links_when_available() {
        let directory = temp_directory();
        let target = directory.join("target.dat");
        fs::write(&target, b"fixture").unwrap();
        let link = account_file(&directory);
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&target, &link);
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&target, &link);
        if created.is_ok() {
            assert!(existing_session_file(&link).is_err());
            assert!(read_saved(&directory).is_err());
            #[cfg(windows)]
            assert!(write_saved(&directory, &saved_account()).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"fixture");
            fs::remove_file(&link).unwrap();
        }
        let directory_link = directory.join("directory-link");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&directory, &directory_link);
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&directory, &directory_link);
        if created.is_ok() {
            assert!(check_session_directory(&directory_link).is_err());
            assert!(read_saved(&directory_link).is_err());
            #[cfg(windows)]
            {
                assert!(write_saved(&directory_link, &saved_account()).is_err());
                fs::remove_dir(&directory_link).unwrap();
            }
            #[cfg(unix)]
            fs::remove_file(&directory_link).unwrap();
        }
        fs::remove_file(target).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
