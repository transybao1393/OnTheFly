//! Connected displays and the observation-space transform of each.

use onthefly_types::{DisplayInfo, Rect};

use crate::ffi::*;
use crate::geometry::{MAX_LONG_EDGE, Mapping, observation_size};

const MAX_DISPLAYS: usize = 16;

#[derive(Debug, Clone, Copy)]
pub struct Display {
    pub id: u32,
    pub index: u32,
    pub builtin: bool,
    /// Global points, origin at the top-left of the primary display.
    pub bounds: Rect,
    pub scale: f64,
    pub mapping: Mapping,
}

fn describe(id: u32, index: u32) -> Display {
    unsafe {
        let b = CGDisplayBounds(id);
        let (pt_w, pt_h) = (b.size.width.max(1.0), b.size.height.max(1.0));
        let (mut px_w, mut px_h) = (pt_w.round() as u32, pt_h.round() as u32);
        let mode = CGDisplayCopyDisplayMode(id);
        if !mode.is_null() {
            let (w, h) = (CGDisplayModeGetPixelWidth(mode), CGDisplayModeGetPixelHeight(mode));
            if w > 0 && h > 0 {
                (px_w, px_h) = (w as u32, h as u32);
            }
            CGDisplayModeRelease(mode);
        }
        let (obs_w, obs_h) = observation_size(px_w, px_h, MAX_LONG_EDGE);
        Display {
            id,
            index,
            builtin: CGDisplayIsBuiltin(id) != 0,
            bounds: Rect { x: b.origin.x, y: b.origin.y, width: pt_w, height: pt_h },
            scale: px_w as f64 / pt_w,
            mapping: Mapping { origin_x: b.origin.x, origin_y: b.origin.y, pt_w, pt_h, obs_w, obs_h },
        }
    }
}

/// Active displays, primary first (the order CoreGraphics reports, which is
/// stable while the arrangement does not change). Never empty.
pub fn list() -> Vec<Display> {
    let mut ids = [0u32; MAX_DISPLAYS];
    let mut count: u32 = 0;
    let err = unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count) };
    let mut ids: Vec<u32> = if err == 0 { ids[..(count as usize).min(MAX_DISPLAYS)].to_vec() } else { Vec::new() };
    let main = unsafe { CGMainDisplayID() };
    if let Some(pos) = ids.iter().position(|id| *id == main) {
        ids.swap(0, pos);
    } else {
        ids.insert(0, main);
    }
    ids.iter().enumerate().map(|(i, id)| describe(*id, i as u32)).collect()
}

pub fn info(d: &Display) -> DisplayInfo {
    let px = ((d.bounds.width * d.scale).round() as u32, (d.bounds.height * d.scale).round() as u32);
    DisplayInfo {
        index: d.index,
        name: format!("{} ({}x{})", if d.builtin { "Built-in display" } else { "External display" }, px.0, px.1),
        primary: d.index == 0,
        width: d.mapping.obs_w,
        height: d.mapping.obs_h,
        bounds: d.bounds,
        scale: d.scale,
    }
}
