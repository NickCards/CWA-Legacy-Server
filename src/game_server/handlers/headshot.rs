
use crate::game_server::packets::portrait::PortraitAppearance;
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

const MAX_IMAGE: usize = 256 * 1024;
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
struct Worker {
    client: reqwest::Client,
    url: reqwest::Url,
    token: String,
}
static WORKER: Lazy<Result<Option<Worker>, String>> = Lazy::new(|| {
    if std::env::var("CWA_HEADSHOTS_ENABLED").as_deref() != Ok("1") {
        return Ok(None);
    }
    let endpoint = std::env::var("CWA_HEADSHOT_URL").map_err(|_| "missing worker URL")?;
    let url = reqwest::Url::parse(&endpoint).map_err(|_| "invalid worker URL")?;
    if url.scheme() != "http"
        || url.host_str().and_then(|host| host.parse::<std::net::Ipv4Addr>().ok())
            != Some(std::net::Ipv4Addr::LOCALHOST)
        || url.path() != "/render"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("worker URL must use HTTP on the local IPv4 host with the render path".into());
    }
    let token = std::env::var("CWA_HEADSHOT_TOKEN").map_err(|_| "missing worker token")?;
    if token.len() != 64
        || !token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid worker token".into());
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(300))
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| "worker HTTP client initialization failed")?;
    Ok(Some(Worker { client, url, token }))
});

fn payload(a: &PortraitAppearance) -> Value {
    json!({"player_guid": a.player_guid, "body_model": a.body_model,
        "head_model": a.head_model, "hair_model": a.hair_model,
        "hair_color": a.hair_color, "eye_color": a.eye_color,
        "skin_tone": a.skin_tone, "face_paint": a.face_paint, "facial_hair": a.facial_hair,
        "attachments": a.attachments.iter().map(|item| json!({
            "model_name": item.model_name, "texture_alias": item.texture_alias,
            "tint_alias": item.tint_alias, "tint": item.tint,
            "composite_effect": item.composite_effect, "slot": item.slot as u32
        })).collect::<Vec<_>>()})
}

fn validate_png(bytes: &[u8]) -> bool {
    validate_png_size(bytes, 128)
}

fn validate_png_size(bytes: &[u8], size: u8) -> bool {
    if bytes.len() > MAX_IMAGE || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return false;
    }
    let mut offset = 8;
    let mut first = true;
    let mut pixels = false;
    while offset + 12 <= bytes.len() {
        let length = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        if length > bytes.len() - offset - 12 {
            return false;
        }
        let kind = &bytes[offset + 4..offset + 8];
        let data = &bytes[offset + 8..offset + 8 + length];
        let crc = u32::from_be_bytes(
            bytes[offset + 8 + length..offset + 12 + length]
                .try_into()
                .unwrap(),
        );
        if crc32fast::hash(&bytes[offset + 4..offset + 8 + length]) != crc {
            return false;
        }
        if first {
            if kind != b"IHDR" || data != [0, 0, 0, size, 0, 0, 0, size, 8, 6, 0, 0, 0] {
                return false;
            }
            first = false;
        } else if kind == b"IDAT" {
            pixels |= length > 0;
        } else if kind == b"IEND" {
            return length == 0 && pixels && offset + 12 == bytes.len();
        } else {
            return false;
        }
        offset += length + 12;
    }
    false
}

pub(super) fn image(appearance: &PortraitAppearance) -> Vec<u8> {
    match render(appearance) {
        Ok(image) => image,
        Err(reason) => {
            crate::info!(
                "[HEADSHOT] target={} unavailable: {}; retaining appearance response",
                appearance.player_guid,
                reason
            );
            vec![]
        }
    }
}

fn render(appearance: &PortraitAppearance) -> Result<Vec<u8>, String> {
    let Some(worker) = WORKER.as_ref().map_err(Clone::clone)? else {
        return Ok(vec![]);
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err("called inside async runtime".into());
    }
    IN_FLIGHT
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < 4).then_some(n + 1)
        })
        .map_err(|_| "worker concurrency limit")?;
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            IN_FLIGHT.fetch_sub(1, Ordering::Release);
        }
    }
    let _permit = Permit;
    crate::DB_RUNTIME.block_on(async {
        let mut response = worker
            .client
            .post(worker.url.clone())
            .bearer_auth(&worker.token)
            .json(&payload(appearance))
            .send()
            .await
            .map_err(|_| "worker connection/timeout failure")?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!("worker HTTP {}", response.status().as_u16()));
        }
        if response
            .headers()
            .get("content-type")
            .and_then(|s| s.to_str().ok())
            != Some("image/png")
            || response
                .content_length()
                .is_some_and(|n| n > MAX_IMAGE as u64)
        {
            return Err("worker image type/size rejected".into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "worker image interrupted")?
        {
            if chunk.len() > MAX_IMAGE - bytes.len() {
                return Err("worker image too large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        if !validate_png(&bytes) {
            return Err("worker PNG rejected".into());
        }
        Ok(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chunk(kind: &[u8], data: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc = crc32fast::Hasher::new();
        crc.update(kind);
        crc.update(data);
        out.extend_from_slice(&crc.finalize().to_be_bytes());
    }
    #[test]
    fn portrait_headshot_png_rejects_truncation_crc_size_and_trailing_data() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(
            b"IHDR",
            &[0, 0, 0, 128, 0, 0, 0, 128, 8, 6, 0, 0, 0],
            &mut png,
        );
        chunk(b"IDAT", &[1, 2, 3], &mut png);
        chunk(b"IEND", &[], &mut png);
        assert!(validate_png(&png));
        for end in 0..png.len() {
            assert!(!validate_png(&png[..end]));
        }
        let mut bad = png.clone();
        bad[20] ^= 1;
        assert!(!validate_png(&bad));
        png.push(0);
        assert!(!validate_png(&png));
        assert!(!validate_png(&vec![0; MAX_IMAGE + 1]));
    }

    #[test]
    #[ignore = "requires the opt-in local headshot worker and original assets"]
    fn portrait_headshot_real_worker_roundtrip() {
        let appearance = PortraitAppearance {
            player_guid: 2,
            body_model: 11,
            head_model: "Char_HumanMaleHead.adr".into(),
            hair_model: "Cust_HumanMale_Hair_FrontFlip.adr".into(),
            hair_color: 9,
            eye_color: 3,
            skin_tone: "HumanPeach".into(),
            face_paint: "None".into(),
            facial_hair: "Cust_HumanMale_FacialHair_CleanShaven.adr".into(),
            attachments: vec![crate::game_server::packets::item::Attachment {
                model_name: "Wear_Human_<gender>_Body_ObiwanV2Tunic.adr".into(),
                texture_alias: "ObiwanV2".into(),
                tint_alias: "".into(),
                tint: 0,
                composite_effect: 0,
                slot: crate::game_server::packets::item::EquipmentSlot::Body,
            }],
        };
        let png = render(&appearance).expect("worker roundtrip");
        assert!(png.len() > 1000 && validate_png(&png));
        assert_eq!(png, render(&appearance).expect("cached roundtrip"));
        let mut unsupported = appearance.clone();
        unsupported.body_model = 202;
        assert!(render(&unsupported).is_err());
        assert!(image(&unsupported).is_empty());
    }
}
