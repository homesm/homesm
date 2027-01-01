//! The QR codes of set-up steps (docs/contracts/module-protocol.md, "Set-up
//! conversations"). A step carries the text; `POST /api/v1/qr` draws it as
//! an SVG picture with the `qrcode` crate, which the UI shows as an image.
//! Nothing is kept: each picture is drawn when it is asked for.

use std::fmt::Write;
use std::sync::Arc;

use axum::Router;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use homesm_protocol::MAX_QR_TEXT;
use qrcode::{Color, EcLevel, QrCode};
use serde::Deserialize;

use crate::api::{ApiError, Auth, Body};
use crate::core::Core;

pub fn routes() -> Router<Arc<Core>> {
    Router::new().route("/qr", post(draw))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    text: String,
}

/// The QR code of a text as SVG: black on white, with a quiet zone of 4
/// modules, one unit of the view box per module, each run of dark modules in
/// a row one rectangle of the path. Error correction level M, which survives
/// 15 % of the code lost to glare on a screen.
pub fn svg(text: &str) -> Result<String, String> {
    if text.is_empty() {
        return Err("a QR code needs a text".into());
    }
    if text.chars().count() > MAX_QR_TEXT {
        return Err(format!("a QR code holds at most {MAX_QR_TEXT} characters"));
    }
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).map_err(|e| e.to_string())?;
    let width = code.width();
    let size = width + 2 * QUIET;
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\">\
         <rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/><path fill=\"#000\" d=\""
    );
    for (y, row) in code.to_colors().chunks(width).enumerate() {
        let mut run = None;
        // A light module after the row ends the last run.
        for (x, c) in row.iter().chain([&Color::Light]).enumerate() {
            match (c, run) {
                (Color::Dark, None) => run = Some(x),
                (Color::Light, Some(start)) => {
                    let (x0, y0) = (start + QUIET, y + QUIET);
                    let _ = write!(out, "M{x0} {y0}h{}v1H{x0}z", x - start);
                    run = None;
                }
                _ => {}
            }
        }
    }
    out.push_str("\"/></svg>");
    Ok(out)
}

/// The light border every QR code needs, in modules.
const QUIET: usize = 4;

async fn draw(Auth(_): Auth, Body(asked): Body<Asked>) -> Result<Response, ApiError> {
    let picture = svg(&asked.text).map_err(|e| ApiError::invalid("text", e))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            // The text may be a sign-in token.
            (header::CACHE_CONTROL, "no-store"),
        ],
        picture,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_a_code_within_the_limits() {
        // Tuya's sign-in code: 39 bytes are version 3 at level M, 29 modules
        // and a quiet zone of 4 on each side.
        let s = svg("tuyaSmart--qrLogin?token=AYk3hD2bS8CqWm").unwrap();
        assert!(s.contains(r#"viewBox="0 0 37 37""#), "{s}");
        assert!(s.starts_with("<svg") && s.contains("<path") && s.ends_with("</svg>"));
        assert!(!s.contains("<script"));
        let longest = svg(&"é".repeat(MAX_QR_TEXT)).unwrap();
        assert!(longest.len() < 64 * 1024, "{}", longest.len());
        assert!(svg("").is_err());
        assert!(svg(&"x".repeat(MAX_QR_TEXT + 1)).is_err());
    }
}
