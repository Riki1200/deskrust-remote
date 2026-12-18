//! The computer's signature (the SHA-256 fingerprint of its certificate)
//! as a QR code and a short code people can read out.

use deskrust_net::Fingerprint;
use eframe::egui::{self, Color32, CornerRadius};
use qrcode::{Color, EcLevel, QrCode};

/// What the QR code holds.
pub(crate) fn payload(fp: &Fingerprint) -> String {
    format!("deskrust-remote:sha256:{}", fp.to_hex(false))
}

/// The first and last bytes, grouped: enough to tell two signatures apart
/// at a glance (the QR and the full text carry all of it).
pub(crate) fn short_code(fp: &Fingerprint) -> String {
    let hex = fp.to_hex(false);
    let group = |s: &str| {
        s.as_bytes()
            .chunks(4)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let n = hex.len();
    if n <= 24 {
        return group(&hex);
    }
    format!("{} … {}", group(&hex[..12]), group(&hex[n - 8..]))
}

/// Draw the QR code, `size` points wide, dark modules on white with the
/// quiet zone QR readers need.
pub(crate) fn show(ui: &mut egui::Ui, fp: &Fingerprint, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(12), Color32::WHITE);
    let Ok(code) = QrCode::with_error_correction_level(payload(fp).as_bytes(), EcLevel::M) else {
        return response;
    };
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2.0;
    let module = size / (width as f32 + quiet * 2.0);
    let origin = rect.min + egui::vec2(module * quiet, module * quiet);
    let dark = Color32::from_rgb(15, 20, 30);
    for (i, c) in colors.iter().enumerate() {
        if *c == Color::Dark {
            let (x, y) = ((i % width) as f32, (i / width) as f32);
            let min = origin + egui::vec2(x * module, y * module);
            // Slight overlap so no hairlines show between modules.
            painter.rect_filled(
                egui::Rect::from_min_size(min, egui::vec2(module + 0.4, module + 0.4)),
                CornerRadius::ZERO,
                dark,
            );
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_and_short_code() {
        let fp = Fingerprint::from_db_line(&format!("v2:sha256:{}", "AB12".repeat(16))).unwrap();
        assert_eq!(
            payload(&fp),
            format!("deskrust-remote:sha256:{}", "AB12".repeat(16))
        );
        assert_eq!(short_code(&fp), "AB12 AB12 AB12 … AB12 AB12");
        assert!(QrCode::with_error_correction_level(payload(&fp).as_bytes(), EcLevel::M).is_ok());
    }
}
