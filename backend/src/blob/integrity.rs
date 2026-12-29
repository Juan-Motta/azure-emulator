use super::{Error, Result, UNSUPPORTED};
use axum::http::{HeaderMap, StatusCode};
use base64::{Engine, engine::general_purpose::STANDARD};
use md5::{Digest, Md5};

pub(super) fn check(headers: &HeaderMap, data: &[u8]) -> Result<String> {
    let transport = headers.get("content-md5");
    if headers.contains_key("x-ms-content-crc64") {
        return Err(if transport.is_some() {
            Error(StatusCode::BAD_REQUEST, "InvalidHeaderValue")
        } else {
            UNSUPPORTED
        });
    }
    // BlockBlob uses the stored MD5 in preference to the transport header.
    let digest = Md5::digest(data);
    if let Some(value) = headers.get("x-ms-blob-content-md5").or(transport) {
        let expected = STANDARD
            .decode(value.as_bytes())
            .ok()
            .filter(|v| v.len() == 16)
            .ok_or(Error(StatusCode::BAD_REQUEST, "InvalidMd5"))?;
        if expected != digest[..] {
            return Err(Error(StatusCode::BAD_REQUEST, "Md5Mismatch"));
        }
    }
    Ok(STANDARD.encode(digest))
}

pub(super) fn range_md5(headers: &HeaderMap, range: bool) -> Result<bool> {
    let md5 = headers.get("x-ms-range-get-content-md5");
    let invalid = Error(StatusCode::BAD_REQUEST, "InvalidHeaderValue");
    if headers.contains_key("x-ms-range-get-content-crc64") {
        return Err(if md5.is_some() { invalid } else { UNSUPPORTED });
    }
    match md5 {
        None => Ok(false),
        Some(v) if range && v == "true" => Ok(true),
        Some(v) if range && v == "false" => Ok(false),
        _ => Err(invalid),
    }
}

pub(super) fn digest_range(bytes: &[u8]) -> Result<String> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(Error(StatusCode::BAD_REQUEST, "InvalidHeaderValue"));
    }
    Ok(STANDARD.encode(Md5::digest(bytes)))
}
