use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use png::{BitDepth, ColorType, Decoder, Encoder, Transformations};
use reqwest::{Client, Response, StatusCode, Url, redirect};
use serde::Deserialize;
use std::{io::Cursor, time::Duration};

const SESSION_PROFILE: &str = "https://sessionserver.mojang.com/session/minecraft/profile/";
const TEXTURE_HOST: &str = "textures.minecraft.net";
const PROFILE_LIMIT: usize = 32 * 1024;
const SKIN_LIMIT: usize = 128 * 1024;
const AVATAR_SIZE: usize = 64;

#[derive(Deserialize)]
struct Profile {
    id: String,
    properties: Vec<Property>,
}

#[derive(Deserialize)]
struct Property {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextureProperty {
    profile_id: String,
    textures: Textures,
}

#[derive(Deserialize)]
struct Textures {
    #[serde(rename = "SKIN")]
    skin: Option<Skin>,
}

#[derive(Deserialize)]
struct Skin {
    url: String,
}

pub fn default_avatar() -> String {
    data_uri(include_bytes!("../assets/steve-avatar.png"))
}

pub async fn minecraft_avatar(uuid: &str) -> Result<Option<String>> {
    let uuid = uuid.replace('-', "").to_ascii_lowercase();
    ensure!(
        uuid.len() == 32 && uuid.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "无效的 Minecraft 玩家 UUID"
    );

    let client = Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .user_agent(concat!("LightCraftLauncher/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let profile = client
        .get(format!("{SESSION_PROFILE}{uuid}"))
        .send()
        .await?;
    if matches!(
        profile.status(),
        StatusCode::NO_CONTENT | StatusCode::NOT_FOUND
    ) {
        return Ok(None);
    }
    let profile: Profile =
        serde_json::from_slice(&response_bytes(profile.error_for_status()?, PROFILE_LIMIT).await?)
            .context("读取 Minecraft 皮肤资料失败")?;
    ensure!(
        profile.id.eq_ignore_ascii_case(&uuid),
        "皮肤资料与玩家不匹配"
    );
    let Some(textures) = profile
        .properties
        .into_iter()
        .find(|property| property.name == "textures")
    else {
        return Ok(None);
    };
    let textures: TextureProperty = serde_json::from_slice(&STANDARD.decode(textures.value)?)
        .context("解析 Minecraft 皮肤地址失败")?;
    ensure!(
        textures.profile_id.eq_ignore_ascii_case(&uuid),
        "皮肤贴图与玩家不匹配"
    );
    let Some(skin) = textures.textures.skin else {
        return Ok(None);
    };
    let url = texture_url(&skin.url)?;
    let response = client.get(url).send().await?.error_for_status()?;
    let bytes = response_bytes(response, SKIN_LIMIT).await?;
    Ok(Some(data_uri(&avatar_png(&bytes)?)))
}

fn texture_url(value: &str) -> Result<Url> {
    let mut url = Url::parse(value)?;
    let hash = url.path().strip_prefix("/texture/").unwrap_or_default();
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str() == Some(TEXTURE_HOST)
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && (32..=64).contains(&hash.len())
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Minecraft 皮肤地址无效"
    );
    if url.scheme() == "http" {
        url.set_scheme("https")
            .map_err(|_| anyhow::anyhow!("无法使用 HTTPS 获取皮肤"))?;
    }
    Ok(url)
}

async fn response_bytes(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= limit as u64),
        "Minecraft 皮肤响应过大"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= limit - bytes.len(), "Minecraft 皮肤响应过大");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn avatar_png(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits { bytes: 1024 * 1024 });
    let mut reader = decoder
        .read_info()
        .context("读取 Minecraft 皮肤 PNG 失败")?;
    let legacy = reader.info().height == 32;
    ensure!(
        reader.info().width == 64 && (legacy || reader.info().height == 64),
        "Minecraft 皮肤尺寸无效"
    );
    let mut decoded = vec![
        0;
        reader
            .output_buffer_size()
            .context("无法确定皮肤贴图尺寸")?
    ];
    let info = reader
        .next_frame(&mut decoded)
        .context("解码 Minecraft 皮肤失败")?;
    let pixel = |x, y| {
        let start = y * info.line_size + x * info.color_type.samples();
        match info.color_type {
            ColorType::Grayscale => [decoded[start], decoded[start], decoded[start], 255],
            ColorType::GrayscaleAlpha => [
                decoded[start],
                decoded[start],
                decoded[start],
                decoded[start + 1],
            ],
            ColorType::Rgb => [decoded[start], decoded[start + 1], decoded[start + 2], 255],
            ColorType::Rgba => [
                decoded[start],
                decoded[start + 1],
                decoded[start + 2],
                decoded[start + 3],
            ],
            ColorType::Indexed => unreachable!("normalization expands palettes"),
        }
    };

    // Legacy skin files without any transparency in the old hat region have no hat.
    let has_hat = !legacy || (0..16).any(|y| (32..64).any(|x| pixel(x, y)[3] < 128));
    let mut avatar = vec![0; AVATAR_SIZE * AVATAR_SIZE * 4];
    for row in 0..8 {
        for column in 0..8 {
            let mut face = pixel(column + 8, row + 8);
            face[3] = 255;
            if has_hat {
                let hat = pixel(column + 40, row + 8);
                let alpha = u16::from(hat[3]);
                for channel in 0..3 {
                    face[channel] = ((u16::from(hat[channel]) * alpha
                        + u16::from(face[channel]) * (255 - alpha)
                        + 127)
                        / 255) as u8;
                }
            }
            let scale = AVATAR_SIZE / 8;
            for y in row * scale..(row + 1) * scale {
                for x in column * scale..(column + 1) * scale {
                    let offset = (y * AVATAR_SIZE + x) * 4;
                    avatar[offset..offset + 4].copy_from_slice(&face);
                }
            }
        }
    }
    let mut png = Vec::new();
    {
        let mut encoder = Encoder::new(&mut png, AVATAR_SIZE as u32, AVATAR_SIZE as u32);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        encoder.write_header()?.write_image_data(&avatar)?;
    }
    Ok(png)
}

fn data_uri(bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", STANDARD.encode(bytes))
}
