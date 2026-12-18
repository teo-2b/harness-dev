//! The app's palette. Dark, quiet surfaces with one warm accent per harness.

use gpui_kit::{rgb, rgba, Hsla, Rgba};

use crate::harness::HarnessKind;

pub const BG_SIDEBAR: u32 = 0x131315;
pub const BG_MAIN: u32 = 0x1a1a1d;
pub const SURFACE: u32 = 0x232327;
pub const SURFACE_HOVER: u32 = 0x2a2a2f;
pub const SELECTED: u32 = 0x2c2c32;
pub const BORDER: u32 = 0x2e2e34;
pub const TEXT: u32 = 0xececef;
pub const TEXT_MUTED: u32 = 0x8e8e98;
pub const TEXT_FAINT: u32 = 0x5c5c66;
pub const DANGER: u32 = 0xf07a6e;
pub const SUCCESS: u32 = 0x5fcf8f;

pub fn c(hex: u32) -> Rgba {
    rgb(hex)
}

pub fn hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Translucent tint, `alpha` in 0..=255.
pub fn tint(hex: u32, alpha: u8) -> Rgba {
    rgba((hex << 8) | alpha as u32)
}

pub fn harness_color(kind: HarnessKind) -> u32 {
    match kind {
        HarnessKind::ClaudeCode => 0xd97757,
        HarnessKind::Codex => 0x8ea4ff,
        HarnessKind::OpenCode => 0xf2c14e,
    }
}
