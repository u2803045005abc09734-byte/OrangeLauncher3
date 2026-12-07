use std::path::PathBuf;
use std::sync::LazyLock;

use freya::prelude::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

const API_BASE: &str = "https://orange-api-7kkb.onrender.com";
const SESSION_FILE: &str = "orange-session.dat";
const SESSION_MAGIC: &[u8] = b"ORANGE_CLIENT_API_SESSION_DPAPI_V1\n";

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct OrangeUser {
    pub id: Uuid,
    pub username: String,
    pub created_at: String,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct OrangeSession {
    pub access_token: String,
    pub expires_at: String,
    pub user: OrangeUser,
    #[serde(default)]
    pub minecraft_account_id: Option<Uuid>,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct OrangeFriendRequest {
    pub id: Uuid,
    pub username: String,
    pub created_at: String,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct OrangeCape {
    pub minecraft_uuid: Uuid,
    pub username: String,
    pub updated_at: String,
    pub texture_url: String,
}

#[derive(Deserialize)]
struct PublicCapesResponse {
    capes: Vec<OrangeCape>,
}

#[derive(Deserialize)]
struct AuthResponse {
    access_token: String,
    expires_at: String,
    user: OrangeUser,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: Option<String>,
}

#[derive(Serialize)]
struct Credentials<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Serialize)]
struct FriendRequestInput<'a> {
    username: &'a str,
}

#[derive(Deserialize)]
struct SentFriendRequest {
    username: String,
}

fn api_url(path: &str) -> String {
    format!("{API_BASE}{path}")
}

fn session_path() -> Result<PathBuf, String> {
    let directory = oneclient_common::paths::config_dir()
        .map_err(|error| format!("Could not find the Orange Client data folder: {error}"))?;
    Ok(directory.join(SESSION_FILE))
}

async fn decode_response<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, String> {
    let status = response.status();
    if !status.is_success() {
        let message = response
            .json::<ErrorBody>()
            .await
            .ok()
            .and_then(|body| body.error)
            .unwrap_or_else(|| format!("Orange server returned HTTP {status}"));
        return Err(if status == reqwest::StatusCode::UNAUTHORIZED {
            format!("AUTH: {message}")
        } else {
            message
        });
    }

    response
        .json::<T>()
        .await
        .map_err(|_| "Orange server returned an invalid response.".to_string())
}

async fn check_response(response: reqwest::Response) -> Result<(), String> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }

    let message = response
        .json::<ErrorBody>()
        .await
        .ok()
        .and_then(|body| body.error)
        .unwrap_or_else(|| format!("Orange server returned HTTP {status}"));
    Err(if status == reqwest::StatusCode::UNAUTHORIZED {
        format!("AUTH: {message}")
    } else {
        message
    })
}

pub async fn register(username: &str, password: &str) -> Result<OrangeSession, String> {
    let response = HTTP
        .post(api_url("/v1/auth/register"))
        .json(&Credentials { username, password })
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server. It may be waking up; try again shortly.".to_string())?;
    let auth: AuthResponse = decode_response(response).await?;
    Ok(OrangeSession {
        access_token: auth.access_token,
        expires_at: auth.expires_at,
        user: auth.user,
        minecraft_account_id: None,
    })
}

pub async fn login(username: &str, password: &str) -> Result<OrangeSession, String> {
    let response = HTTP
        .post(api_url("/v1/auth/login"))
        .json(&Credentials { username, password })
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server. It may be waking up; try again shortly.".to_string())?;
    let auth: AuthResponse = decode_response(response).await?;
    Ok(OrangeSession {
        access_token: auth.access_token,
        expires_at: auth.expires_at,
        user: auth.user,
        minecraft_account_id: None,
    })
}

/// Creates or resumes the account bound to the verified Minecraft profile.
/// The Minecraft access token is sent only for this HTTPS verification call.
pub async fn minecraft_login(
    minecraft_access_token: &str,
    minecraft_account_id: Uuid,
) -> Result<OrangeSession, String> {
    let response = HTTP
        .post(api_url("/v1/auth/minecraft"))
        .bearer_auth(minecraft_access_token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server. It may be waking up; try again shortly.".to_string())?;
    let auth: AuthResponse = decode_response(response).await?;
    Ok(OrangeSession {
        access_token: auth.access_token,
        expires_at: auth.expires_at,
        user: auth.user,
        minecraft_account_id: Some(minecraft_account_id),
    })
}

pub async fn me(token: &str) -> Result<OrangeUser, String> {
    let response = HTTP
        .get(api_url("/v1/me"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    decode_response(response).await
}

/// Lists public Orange community capes from the existing Orange server.
pub async fn community_capes() -> Result<Vec<OrangeCape>, String> {
    let response = HTTP
        .get(api_url("/v1/capes"))
        .send()
        .await
        .map_err(|_| "Could not reach the Orange cape server.".to_string())?;
    let result: PublicCapesResponse = decode_response(response).await?;
    Ok(result.capes)
}

/// Downloads a cape texture from the API-provided relative path. The path is
/// restricted to the public cape route to prevent arbitrary URL fetching.
pub async fn download_cape_texture(texture_path: &str) -> Result<Vec<u8>, String> {
    if !texture_path.starts_with("/v1/capes/player/") || texture_path.contains("..") {
        return Err("The Orange server returned an invalid cape texture path.".to_string());
    }
    let response = HTTP
        .get(api_url(texture_path))
        .send()
        .await
        .map_err(|_| "Could not download this Orange cape.".to_string())?;
    if !response.status().is_success() {
        return Err(format!("The Orange cape server returned HTTP {}.", response.status()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "Could not read the Orange cape image.".to_string())?;
    // Capes may be up to 8192 pixels wide, which the server accepts as a PNG of up to 16 MiB.
    if bytes.is_empty() || bytes.len() > 16 * 1024 * 1024 {
        return Err("The Orange cape image is empty or larger than 16 MiB.".to_string());
    }
    Ok(bytes.to_vec())
}

/// Publishes or replaces the current verified Minecraft account's single cape.
pub async fn publish_cape(token: &str, png: Vec<u8>, private: bool) -> Result<(), String> {
    let response = HTTP
        .put(api_url(if private { "/v1/capes/me?private=1" } else { "/v1/capes/me" }))
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, "image/png")
        .body(png)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange cape server.".to_string())?;
    check_response(response).await
}

pub async fn friends(token: &str) -> Result<Vec<OrangeUser>, String> {
    let response = HTTP
        .get(api_url("/v1/friends"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    decode_response(response).await
}

pub async fn incoming_requests(token: &str) -> Result<Vec<OrangeFriendRequest>, String> {
    let response = HTTP
        .get(api_url("/v1/friends/requests"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    decode_response(response).await
}

pub async fn search_users(token: &str, query: &str) -> Result<Vec<OrangeUser>, String> {
    let mut search_url = url::Url::parse(&api_url("/v1/users/search"))
        .map_err(|_| "The Orange API URL is invalid.".to_string())?;
    search_url.query_pairs_mut().append_pair("q", query);

    let response = HTTP
        .get(search_url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    decode_response(response).await
}

pub async fn send_friend_request(token: &str, username: &str) -> Result<String, String> {
    let response = HTTP
        .post(api_url("/v1/friends/requests"))
        .bearer_auth(token)
        .json(&FriendRequestInput { username })
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    let request: SentFriendRequest = decode_response(response).await?;
    Ok(request.username)
}

pub async fn accept_request(token: &str, request_id: Uuid) -> Result<(), String> {
    let response = HTTP
        .post(api_url(&format!("/v1/friends/requests/{request_id}/accept")))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    check_response(response).await
}

pub async fn reject_request(token: &str, request_id: Uuid) -> Result<(), String> {
    let response = HTTP
        .post(api_url(&format!("/v1/friends/requests/{request_id}/reject")))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    check_response(response).await
}

pub async fn remove_friend(token: &str, friend_id: Uuid) -> Result<(), String> {
    let response = HTTP
        .delete(api_url(&format!("/v1/friends/{friend_id}")))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    check_response(response).await
}

pub async fn logout(token: &str) -> Result<(), String> {
    let response = HTTP
        .post(api_url("/v1/auth/logout"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange server.".to_string())?;
    check_response(response).await
}

pub async fn load_saved_session() -> Result<Option<OrangeSession>, String> {
    let path = session_path()?;
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not read the saved Orange account.".to_string()),
    };

    let json = decode_session_bytes(&bytes)?;
    let session = serde_json::from_slice(&json)
        .map_err(|_| "The saved Orange account data is damaged.".to_string())?;
    Ok(Some(session))
}

pub async fn save_session(session: &OrangeSession) -> Result<(), String> {
    let path = session_path()?;
    let directory = path
        .parent()
        .ok_or_else(|| "Could not find the Orange Client data folder.".to_string())?;
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|_| "Could not create the Orange Client data folder.".to_string())?;

    let json = serde_json::to_vec(session)
        .map_err(|_| "Could not prepare the Orange account for saving.".to_string())?;
    let bytes = encode_session_bytes(&json)?;
    let temporary = path.with_extension("dat.tmp");
    tokio::fs::write(&temporary, bytes)
        .await
        .map_err(|_| "Could not save the Orange account.".to_string())?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(
            &temporary,
            std::fs::Permissions::from_mode(0o600),
        )
        .await;
    }

    tokio::fs::rename(&temporary, &path)
        .await
        .map_err(|_| "Could not finish saving the Orange account.".to_string())?;
    Ok(())
}

pub async fn clear_saved_session() {
    if let Ok(path) = session_path() {
        let _ = tokio::fs::remove_file(path).await;
    }
}

#[cfg(windows)]
fn encode_session_bytes(json: &[u8]) -> Result<Vec<u8>, String> {
    let encrypted = windows_dpapi::protect(json)?;
    let mut result = Vec::with_capacity(SESSION_MAGIC.len() + encrypted.len());
    result.extend_from_slice(SESSION_MAGIC);
    result.extend_from_slice(&encrypted);
    Ok(result)
}

#[cfg(not(windows))]
fn encode_session_bytes(json: &[u8]) -> Result<Vec<u8>, String> {
    Ok(json.to_vec())
}

#[cfg(windows)]
fn decode_session_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    match bytes.strip_prefix(SESSION_MAGIC) {
        Some(ciphertext) => windows_dpapi::unprotect(ciphertext),
        None => Ok(bytes.to_vec()),
    }
}

#[cfg(not(windows))]
fn decode_session_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    Ok(bytes.to_vec())
}

#[cfg(windows)]
mod windows_dpapi {
    use std::{ffi::c_void, ptr, slice};

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "Crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            description: *const u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            data_in: *const DataBlob,
            description: *mut *mut u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    fn take_blob(blob: &mut DataBlob) -> Result<Vec<u8>, String> {
        if blob.pb_data.is_null() {
            return if blob.cb_data == 0 {
                Ok(Vec::new())
            } else {
                Err("Windows returned an empty Orange account buffer.".to_string())
            };
        }
        let bytes = unsafe { slice::from_raw_parts(blob.pb_data, blob.cb_data as usize) }.to_vec();
        unsafe {
            let _ = LocalFree(blob.pb_data.cast());
        }
        blob.pb_data = ptr::null_mut();
        Ok(bytes)
    }

    fn discard_blob(blob: &mut DataBlob) {
        if !blob.pb_data.is_null() {
            unsafe {
                let _ = LocalFree(blob.pb_data.cast());
            }
            blob.pb_data = ptr::null_mut();
        }
    }

    pub(super) fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let length = u32::try_from(plain.len())
            .map_err(|_| "Orange account data is too large for Windows DPAPI.".to_string())?;
        let input = DataBlob {
            cb_data: length,
            pb_data: plain.as_ptr().cast_mut(),
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let description: Vec<u16> = "Orange Client API session\0".encode_utf16().collect();
        let success = unsafe {
            CryptProtectData(
                &input,
                description.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if success == 0 {
            let error = std::io::Error::last_os_error();
            discard_blob(&mut output);
            return Err(format!("Windows could not protect the Orange account: {error}"));
        }
        take_blob(&mut output)
    }

    pub(super) fn unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        let length = u32::try_from(ciphertext.len())
            .map_err(|_| "Encrypted Orange account data is too large.".to_string())?;
        let input = DataBlob {
            cb_data: length,
            pb_data: ciphertext.as_ptr().cast_mut(),
        };
        let mut output = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let mut description: *mut u16 = ptr::null_mut();
        let success = unsafe {
            CryptUnprotectData(
                &input,
                &mut description,
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if !description.is_null() {
            unsafe {
                let _ = LocalFree(description.cast());
            }
        }
        if success == 0 {
            let error = std::io::Error::last_os_error();
            discard_blob(&mut output);
            return Err(format!("Windows could not unlock the Orange account: {error}"));
        }
        take_blob(&mut output)
    }
}

/// Single sign-in: reuses the launcher's Microsoft/Minecraft account. A saved Orange session is
/// reused while it belongs to this account and the server still accepts it; otherwise the
/// Minecraft token of the launcher account is exchanged once for a new session (no second login).
pub async fn ensure_session(account_id: Uuid) -> Result<OrangeSession, String> {
    if let Ok(Some(saved)) = load_saved_session().await {
        if saved.minecraft_account_id == Some(account_id) && me(&saved.access_token).await.is_ok() {
            return Ok(saved);
        }
    }

    let minecraft = crate::launcher::state()
        .map_err(|error| error.to_string())?
        .auth
        .account_for_launch(account_id)
        .await
        .map_err(|error| error.to_string())?;
    if !minecraft.is_microsoft() || minecraft.access_token.is_empty() {
        return Err("Sign in with a Microsoft Minecraft account in the launcher first.".to_string());
    }

    // The free Orange server may be asleep; give it a few tries to wake up.
    let mut last_error = String::new();
    for attempt in 0..4 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        }
        match minecraft_login(&minecraft.access_token, account_id).await {
            Ok(session) => {
                let _ = save_session(&session).await;
                return Ok(session);
            }
            Err(error) if error.starts_with("AUTH:") => {
                return Err(error.trim_start_matches("AUTH:").trim().to_string());
            }
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

/// Starts the single sign-in once per launcher account as soon as a Microsoft account is available.
pub fn use_auto_session(
    mut session: State<Option<OrangeSession>>,
    mut message: State<Option<String>>,
    mut busy: State<bool>,
    on_ready: impl Fn(OrangeSession) + 'static,
) {
    let query = crate::hooks::use_current_account();
    let account = crate::hooks::try_default_account(&query);
    let attempted = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(None::<Uuid>)));
    let Some(account) = account else { return };
    if !account.is_microsoft() || account.needs_sign_in() || attempted.get() == Some(account.id) {
        return;
    }
    attempted.set(Some(account.id));
    let account_id = account.id;
    spawn_global(async move {
        busy.set(true);
        match ensure_session(account_id).await {
            Ok(auth) => {
                session.set(Some(auth.clone()));
                on_ready(auth);
            }
            Err(error) => message.set(Some(error)),
        }
        busy.set(false);
    });
}

/// Removes the current account's published cape.
pub async fn delete_cape(token: &str) -> Result<(), String> {
    let response = HTTP
        .delete(api_url("/v1/capes/me"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "Could not reach the Orange cape server.".to_string())?;
    check_response(response).await
}
