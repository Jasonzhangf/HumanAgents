//! Pure geometry validation and coordinate mapping (zero I/O).

use crate::types::{CuaError, CuaErrorCode, WindowBounds};

fn integral_rect(b: WindowBounds) -> Option<(i64, i64, i64, i64)> {
    if !b.is_valid() {
        return None;
    }
    Some((
        b.x.round() as i64,
        b.y.round() as i64,
        b.width.round() as i64,
        b.height.round() as i64,
    ))
}

/// Verifies CG bounds stayed unchanged around an AX read and agree on integral points.
pub fn validate_window_bounds(
    before: WindowBounds,
    after: WindowBounds,
    accessibility: Option<WindowBounds>,
) -> Result<(), CuaError> {
    if !before.is_valid() || !after.is_valid() {
        return Err(CuaError::new(
            CuaErrorCode::WindowUnavailable,
            "Window returned invalid bounds",
        ));
    }
    if !before.approx_eq(&after) {
        return Err(CuaError::new(
            CuaErrorCode::WindowChanged,
            "Window moved or resized while checking geometry; read fresh state",
        ));
    }
    if let Some(ax_bounds) = accessibility {
        if let (Some(ax_rect), Some(cg_rect)) = (integral_rect(ax_bounds), integral_rect(after)) {
            if ax_rect != cg_rect {
                return Err(CuaError::new(
                    CuaErrorCode::WindowChanged,
                    "Window display and accessibility bounds disagree; read fresh state or restore window",
                ));
            }
        }
    }
    Ok(())
}

/// Window-local coordinates remain valid across moves, but reject resizes or unobserved windows.
pub fn validate_observed_size(
    observed: Option<WindowBounds>,
    current: WindowBounds,
) -> Result<(), CuaError> {
    let obs = observed.ok_or_else(|| {
        CuaError::new(
            CuaErrorCode::StaleSnapshot,
            "Window has no prior observation; call ax_tree or screenshot first",
        )
    })?;
    if !obs.is_valid() || !current.is_valid() {
        return Err(CuaError::new(
            CuaErrorCode::WindowUnavailable,
            "Window bounds are invalid",
        ));
    }
    if (obs.width - current.width).abs() >= 0.5 || (obs.height - current.height).abs() >= 0.5 {
        return Err(CuaError::new(
            CuaErrorCode::WindowChanged,
            "Window size changed since last observation; read ax_tree or take a screenshot first",
        ));
    }
    Ok(())
}

/// Converts window-local coordinates `(x, y)` to global screen coordinates after bounds check.
pub fn window_point_to_screen(window: WindowBounds, x: f64, y: f64) -> Result<(f64, f64), CuaError> {
    if !window.is_valid() {
        return Err(CuaError::new(
            CuaErrorCode::WindowUnavailable,
            "Window bounds are invalid",
        ));
    }
    if !x.is_finite() || !y.is_finite() {
        return Err(CuaError::invalid("Coordinates must be finite numbers"));
    }
    if x < 0.0 || y < 0.0 || x > window.width || y > window.height {
        return Err(CuaError::invalid(format!(
            "Point ({x}, {y}) is outside window bounds ({}x{})",
            window.width, window.height
        )));
    }
    Ok((window.x + x, window.y + y))
}

/// Computes aspect-preserving target pixel dimensions bounded by `long_edge`.
pub fn compute_target_dimensions(src_w: u32, src_h: u32, long_edge: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || long_edge == 0 {
        return (src_w, src_h);
    }
    let max_side = src_w.max(src_h);
    if max_side <= long_edge {
        return (src_w, src_h);
    }
    let ratio = (long_edge as f64) / (max_side as f64);
    let tw = ((src_w as f64) * ratio).round().max(1.0) as u32;
    let th = ((src_h as f64) * ratio).round().max(1.0) as u32;
    (tw, th)
}
