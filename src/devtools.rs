use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFrameKind {
    None,
    PhoneIPhone,
    PhonePixel,
    Tablet,
    Monitor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragHandleAxis {
    Right,
    Bottom,
    Corner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorSchemeOverride {
    #[default]
    Auto,
    Dark,
    Light,
}

impl ColorSchemeOverride {
    #[allow(dead_code)]
    pub fn key(self) -> &'static str {
        match self {
            ColorSchemeOverride::Auto => "auto",
            ColorSchemeOverride::Dark => "dark",
            ColorSchemeOverride::Light => "light",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ColorSchemeOverride::Auto => "Auto",
            ColorSchemeOverride::Dark => "Dark",
            ColorSchemeOverride::Light => "Light",
        }
    }

    pub fn next(self) -> Self {
        match self {
            ColorSchemeOverride::Auto => ColorSchemeOverride::Dark,
            ColorSchemeOverride::Dark => ColorSchemeOverride::Light,
            ColorSchemeOverride::Light => ColorSchemeOverride::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewportScaleMode {
    #[default]
    Fit,
    Percent(u16),
}

impl ViewportScaleMode {
    #[allow(dead_code)]
    pub fn key(self) -> String {
        match self {
            ViewportScaleMode::Fit => "fit".to_string(),
            ViewportScaleMode::Percent(p) => p.to_string(),
        }
    }

    #[allow(dead_code)]
    pub fn from_key(key: &str) -> Option<Self> {
        let trimmed = key.trim().trim_end_matches('%').to_ascii_lowercase();
        if trimmed == "fit" || trimmed == "auto" {
            return Some(ViewportScaleMode::Fit);
        }
        let pct = trimmed.parse::<u16>().ok()?;
        Some(ViewportScaleMode::Percent(pct.clamp(25, 200)))
    }

    pub fn next(self) -> Self {
        match self {
            ViewportScaleMode::Fit => ViewportScaleMode::Percent(50),
            ViewportScaleMode::Percent(50) => ViewportScaleMode::Percent(75),
            ViewportScaleMode::Percent(75) => ViewportScaleMode::Percent(100),
            ViewportScaleMode::Percent(100) => ViewportScaleMode::Percent(125),
            _ => ViewportScaleMode::Fit,
        }
    }

    pub fn label(self) -> String {
        match self {
            ViewportScaleMode::Fit => "Fit".to_string(),
            ViewportScaleMode::Percent(p) => format!("{p}%"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportPreset {
    Responsive,
    IPhoneSE,
    IPhone15Pro,
    Pixel8,
    GalaxyS24,
    IPadAir,
    IPadPro,
    Desktop1080p,
    Desktop1440p,
}

impl ViewportPreset {
    pub const ALL: &'static [ViewportPreset] = &[
        ViewportPreset::Responsive,
        ViewportPreset::IPhoneSE,
        ViewportPreset::IPhone15Pro,
        ViewportPreset::Pixel8,
        ViewportPreset::GalaxyS24,
        ViewportPreset::IPadAir,
        ViewportPreset::IPadPro,
        ViewportPreset::Desktop1080p,
        ViewportPreset::Desktop1440p,
    ];

    #[allow(dead_code)]
    pub fn key(self) -> &'static str {
        match self {
            ViewportPreset::Responsive => "responsive",
            ViewportPreset::IPhoneSE => "iphone_se",
            ViewportPreset::IPhone15Pro => "iphone",
            ViewportPreset::Pixel8 => "pixel",
            ViewportPreset::GalaxyS24 => "galaxy_s24",
            ViewportPreset::IPadAir => "ipad",
            ViewportPreset::IPadPro => "ipad_pro",
            ViewportPreset::Desktop1080p => "1080p",
            ViewportPreset::Desktop1440p => "1440p",
        }
    }

    pub fn frame_kind(self) -> DeviceFrameKind {
        match self {
            ViewportPreset::Responsive => DeviceFrameKind::None,
            ViewportPreset::IPhoneSE | ViewportPreset::IPhone15Pro => DeviceFrameKind::PhoneIPhone,
            ViewportPreset::Pixel8 | ViewportPreset::GalaxyS24 => DeviceFrameKind::PhonePixel,
            ViewportPreset::IPadAir | ViewportPreset::IPadPro => DeviceFrameKind::Tablet,
            ViewportPreset::Desktop1080p | ViewportPreset::Desktop1440p => DeviceFrameKind::Monitor,
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "responsive" | "custom" => Some(ViewportPreset::Responsive),
            "iphone_se" | "iphonese" | "se" => Some(ViewportPreset::IPhoneSE),
            "iphone" | "iphone15" | "iphone_15_pro" | "mobile" => Some(ViewportPreset::IPhone15Pro),
            "pixel" | "pixel8" | "pixel_8" | "android" => Some(ViewportPreset::Pixel8),
            "galaxy_s24" | "galaxys24" | "s24" | "samsung" => Some(ViewportPreset::GalaxyS24),
            "ipad" | "ipad_air" | "tablet" => Some(ViewportPreset::IPadAir),
            "ipad_pro" | "ipadpro" => Some(ViewportPreset::IPadPro),
            "1080p" | "desktop_1080p" | "fhd" => Some(ViewportPreset::Desktop1080p),
            "1440p" | "desktop_1440p" | "qhd" => Some(ViewportPreset::Desktop1440p),
            _ => None,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            ViewportPreset::Responsive => "Responsive",
            ViewportPreset::IPhoneSE => "iPhone SE",
            ViewportPreset::IPhone15Pro => "iPhone",
            ViewportPreset::Pixel8 => "Pixel",
            ViewportPreset::GalaxyS24 => "S24",
            ViewportPreset::IPadAir => "iPad",
            ViewportPreset::IPadPro => "iPad Pro",
            ViewportPreset::Desktop1080p => "1080p",
            ViewportPreset::Desktop1440p => "1440p",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            ViewportPreset::Responsive => "Responsive",
            ViewportPreset::IPhoneSE => "iPhone SE (375×667)",
            ViewportPreset::IPhone15Pro => "iPhone 15 Pro (393×852)",
            ViewportPreset::Pixel8 => "Pixel 8 (412×915)",
            ViewportPreset::GalaxyS24 => "Galaxy S24 (360×780)",
            ViewportPreset::IPadAir => "iPad Air (820×1180)",
            ViewportPreset::IPadPro => "iPad Pro (1024×1366)",
            ViewportPreset::Desktop1080p => "Desktop 1080p (1920×1080)",
            ViewportPreset::Desktop1440p => "Desktop 1440p (2560×1440)",
        }
    }

    #[cfg(test)]
    pub fn model_name(self) -> &'static str {
        match self {
            ViewportPreset::Responsive => "Responsive",
            ViewportPreset::IPhoneSE => "iPhone SE",
            ViewportPreset::IPhone15Pro => "iPhone 15 Pro",
            ViewportPreset::Pixel8 => "Pixel 8",
            ViewportPreset::GalaxyS24 => "Galaxy S24",
            ViewportPreset::IPadAir => "iPad Air",
            ViewportPreset::IPadPro => "iPad Pro",
            ViewportPreset::Desktop1080p => "Desktop 1080p",
            ViewportPreset::Desktop1440p => "Desktop 1440p",
        }
    }

    pub fn dimensions(self) -> (u32, u32, f64, bool) {
        match self {
            ViewportPreset::Responsive => (393, 852, 1.0, false),
            ViewportPreset::IPhoneSE => (375, 667, 2.0, true),
            ViewportPreset::IPhone15Pro => (393, 852, 3.0, true),
            ViewportPreset::Pixel8 => (412, 915, 2.625, true),
            ViewportPreset::GalaxyS24 => (360, 780, 3.0, true),
            ViewportPreset::IPadAir => (820, 1180, 2.0, true),
            ViewportPreset::IPadPro => (1024, 1366, 2.0, true),
            ViewportPreset::Desktop1080p => (1920, 1080, 1.0, false),
            ViewportPreset::Desktop1440p => (2560, 1440, 1.0, false),
        }
    }

    pub fn user_agent(self) -> Option<&'static str> {
        match self {
            ViewportPreset::IPhoneSE | ViewportPreset::IPhone15Pro => Some(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
            ),
            ViewportPreset::Pixel8 | ViewportPreset::GalaxyS24 => Some(
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36",
            ),
            ViewportPreset::IPadAir | ViewportPreset::IPadPro => Some(
                "Mozilla/5.0 (iPad; CPU OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
            ),
            ViewportPreset::Responsive
            | ViewportPreset::Desktop1080p
            | ViewportPreset::Desktop1440p => None,
        }
    }

    #[cfg(test)]
    pub fn is_mobile(self) -> bool {
        self.dimensions().3
    }

    #[cfg(test)]
    pub fn cdp_metrics_json(self) -> String {
        let (width, height, dpr, mobile) = self.dimensions();
        format!(
            r#"{{"width":{width},"height":{height},"deviceScaleFactor":{dpr},"mobile":{mobile}}}"#
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPreset {
    Fast4G,
    Slow4G,
    Fast3G,
    Slow3G,
    Offline,
}

impl NetworkPreset {
    pub const ALL: &'static [NetworkPreset] = &[
        NetworkPreset::Fast4G,
        NetworkPreset::Slow4G,
        NetworkPreset::Fast3G,
        NetworkPreset::Slow3G,
        NetworkPreset::Offline,
    ];

    #[allow(dead_code)]
    pub fn key(self) -> &'static str {
        match self {
            NetworkPreset::Fast4G => "fast_4g",
            NetworkPreset::Slow4G => "slow_4g",
            NetworkPreset::Fast3G => "fast_3g",
            NetworkPreset::Slow3G => "slow_3g",
            NetworkPreset::Offline => "offline",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "fast_4g" | "fast4g" | "4g" => Some(NetworkPreset::Fast4G),
            "slow_4g" | "slow4g" => Some(NetworkPreset::Slow4G),
            "fast_3g" | "fast3g" | "3g" => Some(NetworkPreset::Fast3G),
            "slow_3g" | "slow3g" => Some(NetworkPreset::Slow3G),
            "offline" => Some(NetworkPreset::Offline),
            _ => None,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            NetworkPreset::Fast4G => "Fast 4G",
            NetworkPreset::Slow4G => "Slow 4G",
            NetworkPreset::Fast3G => "Fast 3G",
            NetworkPreset::Slow3G => "Slow 3G",
            NetworkPreset::Offline => "Offline",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            NetworkPreset::Fast4G => "Fast 4G (4 Mbps, 40ms)",
            NetworkPreset::Slow4G => "Slow 4G (1.6 Mbps, 150ms)",
            NetworkPreset::Fast3G => "Fast 3G (1.6 Mbps, 150ms)",
            NetworkPreset::Slow3G => "Slow 3G (500 Kbps, 400ms)",
            NetworkPreset::Offline => "Offline",
        }
    }

    pub fn cdp_conditions_json(preset: Option<Self>) -> String {
        match preset {
            None => r#"{"offline":false,"latency":0,"downloadThroughput":-1,"uploadThroughput":-1}"#
                .to_string(),
            Some(NetworkPreset::Fast4G) => {
                r#"{"offline":false,"latency":40,"downloadThroughput":500000,"uploadThroughput":187500}"#
                    .to_string()
            }
            Some(NetworkPreset::Slow4G) => {
                r#"{"offline":false,"latency":150,"downloadThroughput":200000,"uploadThroughput":93750}"#
                    .to_string()
            }
            Some(NetworkPreset::Fast3G) => {
                r#"{"offline":false,"latency":150,"downloadThroughput":200000,"uploadThroughput":93750}"#
                    .to_string()
            }
            Some(NetworkPreset::Slow3G) => {
                r#"{"offline":false,"latency":400,"downloadThroughput":62500,"uploadThroughput":62500}"#
                    .to_string()
            }
            Some(NetworkPreset::Offline) => {
                r#"{"offline":true,"latency":0,"downloadThroughput":0,"uploadThroughput":0}"#
                    .to_string()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TabDevState {
    pub viewport: Option<ViewportPreset>,
    pub custom_width: u32,
    pub custom_height: u32,
    pub dpr_override: Option<f64>,
    pub touch_override: Option<bool>,
    pub color_scheme: ColorSchemeOverride,
    pub cpu_throttle: u8,
    pub viewport_rotated: bool,
    pub viewport_scale_mode: ViewportScaleMode,
    pub show_device_frame: bool,
    pub network: Option<NetworkPreset>,
    pub disable_cache: bool,
    pub last_viewport: Option<ViewportPreset>,
}

impl Default for TabDevState {
    fn default() -> Self {
        Self {
            viewport: None,
            custom_width: 393,
            custom_height: 852,
            dpr_override: None,
            touch_override: None,
            color_scheme: ColorSchemeOverride::Auto,
            cpu_throttle: 1,
            viewport_rotated: false,
            viewport_scale_mode: ViewportScaleMode::Fit,
            show_device_frame: false,
            network: None,
            disable_cache: false,
            last_viewport: None,
        }
    }
}

impl TabDevState {
    pub fn is_active(&self) -> bool {
        self.viewport.is_some()
            || self.network.is_some()
            || self.disable_cache
            || self.cpu_throttle > 1
            || self.color_scheme != ColorSchemeOverride::Auto
    }

    pub fn effective_viewport_dims(&self) -> Option<(u32, u32, f64, bool)> {
        let vp = self.viewport?;
        if vp == ViewportPreset::Responsive {
            let w = self.custom_width.clamp(200, 3000);
            let h = self.custom_height.clamp(200, 2400);
            let dpr = self.dpr_override.unwrap_or(1.0);
            let touch = self.touch_override.unwrap_or(false);
            return Some((w, h, dpr, touch));
        }
        let (w, h, dpr, mobile) = vp.dimensions();
        let eff_dpr = self.dpr_override.unwrap_or(dpr);
        let eff_touch = self.touch_override.unwrap_or(mobile);
        if self.viewport_rotated && vp.frame_kind() != DeviceFrameKind::Monitor {
            Some((h, w, eff_dpr, eff_touch))
        } else {
            Some((w, h, eff_dpr, eff_touch))
        }
    }

    pub fn effective_touch(&self) -> bool {
        self.effective_viewport_dims().is_some_and(|d| d.3)
    }

    pub fn effective_user_agent(&self) -> Option<&'static str> {
        self.viewport.and_then(|vp| vp.user_agent())
    }

    pub fn emulated_media_json(&self) -> String {
        match self.color_scheme {
            ColorSchemeOverride::Auto => r#"{"features":[]}"#.to_string(),
            ColorSchemeOverride::Dark => {
                r#"{"features":[{"name":"prefers-color-scheme","value":"dark"}]}"#.to_string()
            }
            ColorSchemeOverride::Light => {
                r#"{"features":[{"name":"prefers-color-scheme","value":"light"}]}"#.to_string()
            }
        }
    }

    pub fn cdp_metrics_json(&self, scale: f64) -> Option<String> {
        let (width, height, dpr, mobile) = self.effective_viewport_dims()?;
        let clamped_scale = (scale.clamp(0.15, 2.0) * 1000.0).round() / 1000.0;
        Some(format!(
            r#"{{"width":{width},"height":{height},"deviceScaleFactor":{dpr},"mobile":{mobile},"scale":{clamped_scale}}}"#
        ))
    }

    pub fn badge_text(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(vp) = self.viewport {
            if vp == ViewportPreset::Responsive {
                let w = self.custom_width.clamp(200, 3000);
                let h = self.custom_height.clamp(200, 2400);
                parts.push(format!("{w} × {h}"));
            } else if self.viewport_rotated && vp.frame_kind() != DeviceFrameKind::Monitor {
                parts.push(format!("{} ↻", vp.short_label()));
            } else {
                parts.push(vp.short_label().to_string());
            }
        }
        if let Some(net) = self.network {
            parts.push(net.short_label().to_string());
        }
        if self.cpu_throttle > 1 {
            parts.push(format!("CPU {}x", self.cpu_throttle));
        }
        if self.disable_cache {
            parts.push("No Cache".to_string());
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" · "))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceStageLayout {
    pub preset: ViewportPreset,
    pub frame_kind: DeviceFrameKind,
    pub rotated: bool,
    pub show_frame: bool,
    pub show_handles: bool,
    pub logical_w: u32,
    pub logical_h: u32,
    pub dpr: f64,
    pub render_scale: f64,
    pub viewport_px: (i32, i32, i32, i32), // (left, top, right, bottom)
    pub bezel_px: (i32, i32, i32, i32),    // (left, top, right, bottom)
    pub bezel_radius_px: i32,
    pub handle_r_px: (i32, i32, i32, i32),
    pub handle_b_px: (i32, i32, i32, i32),
    pub handle_c_px: (i32, i32, i32, i32),
    pub stage_px: (i32, i32, i32, i32),
}

impl DeviceStageLayout {
    pub fn hit_test_handle(&self, x: i32, y: i32) -> Option<DragHandleAxis> {
        if !self.show_handles {
            return None;
        }
        let contains = |r: (i32, i32, i32, i32)| x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3;
        if contains(self.handle_c_px) {
            Some(DragHandleAxis::Corner)
        } else if contains(self.handle_r_px) {
            Some(DragHandleAxis::Right)
        } else if contains(self.handle_b_px) {
            Some(DragHandleAxis::Bottom)
        } else {
            None
        }
    }
}

pub fn compute_device_stage_layout(
    stage_px: (i32, i32, i32, i32),
    dpi_scale: f32,
    dev: &TabDevState,
) -> Option<DeviceStageLayout> {
    let preset = dev.viewport?;
    let frame_kind = preset.frame_kind();
    let rotated = dev.viewport_rotated
        && !matches!(frame_kind, DeviceFrameKind::Monitor | DeviceFrameKind::None);
    let (logical_w, logical_h, dpr, _) = dev.effective_viewport_dims()?;
    let scale = dpi_scale.max(0.5);

    let stage_w_px = (stage_px.2 - stage_px.0).max(1);
    let stage_h_px = (stage_px.3 - stage_px.1).max(1);
    let stage_w_dip = stage_w_px as f32 / scale;
    let stage_h_dip = stage_h_px as f32 / scale;

    let show_frame = dev.show_device_frame && frame_kind != DeviceFrameKind::None;
    let (bl, bt, br, bb, radius_dip): (f32, f32, f32, f32, f32) = if !show_frame {
        (1.0, 1.0, 1.0, 1.0, 0.0)
    } else {
        match (frame_kind, rotated) {
            (DeviceFrameKind::PhoneIPhone | DeviceFrameKind::PhonePixel, false) => {
                (10.0, 24.0, 10.0, 22.0, 26.0)
            }
            (DeviceFrameKind::PhoneIPhone | DeviceFrameKind::PhonePixel, true) => {
                (24.0, 10.0, 22.0, 10.0, 26.0)
            }
            (DeviceFrameKind::Tablet, false) => (12.0, 16.0, 12.0, 14.0, 18.0),
            (DeviceFrameKind::Tablet, true) => (16.0, 12.0, 14.0, 12.0, 18.0),
            (DeviceFrameKind::Monitor, _) => (10.0, 12.0, 10.0, 16.0, 8.0),
            (DeviceFrameKind::None, _) => (1.0, 1.0, 1.0, 1.0, 0.0),
        }
    };

    let stand_dip = if show_frame && frame_kind == DeviceFrameKind::Monitor {
        26.0
    } else {
        0.0
    };
    let show_handles = preset == ViewportPreset::Responsive;
    let handle_dip = if show_handles { 12.0 } else { 0.0 };
    let pad_x = 34.0 + handle_dip;
    let pad_top = 18.0;
    let pad_bottom = 24.0 + stand_dip + handle_dip;

    let avail_w = (stage_w_dip - pad_x * 2.0 - bl - br).max(160.0);
    let avail_h = (stage_h_dip - pad_top - pad_bottom - bt - bb).max(160.0);

    let max_fit = (avail_w / logical_w as f32)
        .min(avail_h / logical_h as f32)
        .clamp(0.15, 1.5);

    let render_scale = match dev.viewport_scale_mode {
        ViewportScaleMode::Fit => max_fit.min(1.0),
        ViewportScaleMode::Percent(p) => (p as f32 / 100.0).min(1.25).max(0.15),
    } as f64;

    let screen_w_px = (logical_w as f32 * render_scale as f32 * scale)
        .round()
        .max(120.0) as i32;
    let screen_h_px = (logical_h as f32 * render_scale as f32 * scale)
        .round()
        .max(120.0) as i32;

    let bl_px = (bl * scale).round() as i32;
    let bt_px = (bt * scale).round() as i32;
    let br_px = (br * scale).round() as i32;
    let bb_px = (bb * scale).round() as i32;

    let bezel_w_px = screen_w_px + bl_px + br_px;
    let bezel_h_px = screen_h_px + bt_px + bb_px;

    let bezel_left = stage_px.0 + ((stage_w_px - bezel_w_px) / 2).max(0);
    let bezel_top = stage_px.1 + (pad_top * scale).round() as i32;
    let bezel_right = bezel_left + bezel_w_px;
    let bezel_bottom = bezel_top + bezel_h_px;

    let viewport_px = (
        bezel_left + bl_px,
        bezel_top + bt_px,
        bezel_left + bl_px + screen_w_px,
        bezel_top + bt_px + screen_h_px,
    );

    let handle_px = if show_handles {
        (handle_dip * scale).round().max(10.0) as i32
    } else {
        0
    };
    let handle_r_px = (bezel_right, bezel_top, bezel_right + handle_px, bezel_bottom);
    let handle_b_px = (bezel_left, bezel_bottom, bezel_right, bezel_bottom + handle_px);
    let handle_c_px = (
        bezel_right,
        bezel_bottom,
        bezel_right + handle_px,
        bezel_bottom + handle_px,
    );

    Some(DeviceStageLayout {
        preset,
        frame_kind,
        rotated,
        show_frame,
        show_handles,
        logical_w,
        logical_h,
        dpr,
        render_scale,
        viewport_px,
        bezel_px: (bezel_left, bezel_top, bezel_right, bezel_bottom),
        bezel_radius_px: (radius_dip * scale).round() as i32,
        handle_r_px,
        handle_b_px,
        handle_c_px,
        stage_px,
    })
}

pub fn is_localhost_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    matches!(
        parsed.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_presets_and_cdp_json() {
        assert_eq!(
            ViewportPreset::from_key("responsive"),
            Some(ViewportPreset::Responsive)
        );
        assert_eq!(
            ViewportPreset::from_key("iphone_se"),
            Some(ViewportPreset::IPhoneSE)
        );
        assert_eq!(
            ViewportPreset::from_key("iphone"),
            Some(ViewportPreset::IPhone15Pro)
        );
        assert_eq!(
            ViewportPreset::from_key("galaxy_s24"),
            Some(ViewportPreset::GalaxyS24)
        );
        assert_eq!(
            ViewportPreset::from_key("ipad_pro"),
            Some(ViewportPreset::IPadPro)
        );
        assert_eq!(
            ViewportPreset::from_key("1080p"),
            Some(ViewportPreset::Desktop1080p)
        );
        assert_eq!(ViewportPreset::from_key("unknown"), None);
        assert!(ViewportPreset::IPhone15Pro.is_mobile());
        assert!(!ViewportPreset::Desktop1080p.is_mobile());
        assert!(ViewportPreset::IPhone15Pro.user_agent().is_some());
        assert!(ViewportPreset::Responsive.user_agent().is_none());
        assert_eq!(ViewportPreset::IPhone15Pro.model_name(), "iPhone 15 Pro");

        let json: serde_json::Value =
            serde_json::from_str(&ViewportPreset::IPhone15Pro.cdp_metrics_json()).unwrap();
        assert_eq!(json["width"], 393);
        assert_eq!(json["height"], 852);
        assert_eq!(json["mobile"], true);
    }

    #[test]
    fn network_presets_and_cdp_json() {
        assert_eq!(
            NetworkPreset::from_key("fast_4g"),
            Some(NetworkPreset::Fast4G)
        );
        assert_eq!(
            NetworkPreset::from_key("slow_4g"),
            Some(NetworkPreset::Slow4G)
        );
        assert_eq!(
            NetworkPreset::from_key("slow_3g"),
            Some(NetworkPreset::Slow3G)
        );
        assert_eq!(
            NetworkPreset::from_key("offline"),
            Some(NetworkPreset::Offline)
        );

        let off: serde_json::Value =
            serde_json::from_str(&NetworkPreset::cdp_conditions_json(Some(
                NetworkPreset::Offline,
            )))
            .unwrap();
        assert_eq!(off["offline"], true);
        assert_eq!(off["downloadThroughput"], 0);

        let online: serde_json::Value =
            serde_json::from_str(&NetworkPreset::cdp_conditions_json(None)).unwrap();
        assert_eq!(online["offline"], false);
        assert_eq!(online["downloadThroughput"], -1);
    }

    #[test]
    fn tab_dev_state_badge_overrides_and_localhost() {
        let mut st = TabDevState::default();
        assert!(!st.show_device_frame);
        assert!(!st.is_active());
        assert_eq!(st.badge_text(), None);

        st.viewport = Some(ViewportPreset::IPadAir);
        st.network = Some(NetworkPreset::Slow3G);
        st.cpu_throttle = 4;
        st.disable_cache = true;
        st.color_scheme = ColorSchemeOverride::Light;
        assert!(st.is_active());
        assert_eq!(
            st.badge_text().as_deref(),
            Some("iPad · Slow 3G · CPU 4x · No Cache")
        );
        assert!(st.emulated_media_json().contains("light"));

        st.viewport = Some(ViewportPreset::Responsive);
        st.custom_width = 768;
        st.custom_height = 900;
        st.dpr_override = Some(2.0);
        st.touch_override = Some(true);
        assert_eq!(st.effective_viewport_dims(), Some((768, 900, 2.0, true)));
        assert!(st.badge_text().unwrap().starts_with("768 × 900"));

        assert!(is_localhost_url("http://localhost:3000/app"));
        assert!(is_localhost_url("https://127.0.0.1:8443/"));
        assert!(is_localhost_url("http://[::1]:5173/"));
        assert!(!is_localhost_url("https://example.com/localhost"));
        assert!(!is_localhost_url("edgey://settings"));
    }

    #[test]
    fn device_stage_layout_top_anchored_handles_and_rotates() {
        let mut st = TabDevState::default();
        assert!(!st.show_device_frame);
        assert!(compute_device_stage_layout((0, 106, 1280, 800), 1.0, &st).is_none());

        st.viewport = Some(ViewportPreset::Responsive);
        let responsive = compute_device_stage_layout((0, 106, 1280, 800), 1.0, &st).unwrap();
        assert!(responsive.show_handles);
        assert_eq!(
            responsive.hit_test_handle(responsive.handle_r_px.0 + 4, responsive.handle_r_px.1 + 10),
            Some(DragHandleAxis::Right)
        );
        assert_eq!(
            responsive.hit_test_handle(responsive.handle_b_px.0 + 10, responsive.handle_b_px.1 + 4),
            Some(DragHandleAxis::Bottom)
        );
        assert_eq!(
            responsive.hit_test_handle(responsive.handle_c_px.0 + 4, responsive.handle_c_px.1 + 4),
            Some(DragHandleAxis::Corner)
        );
        assert_eq!(responsive.hit_test_handle(10, 200), None);

        st.viewport = Some(ViewportPreset::IPhone15Pro);
        let portrait = compute_device_stage_layout((0, 106, 1280, 800), 1.0, &st).unwrap();
        assert_eq!(portrait.logical_w, 393);
        assert_eq!(portrait.logical_h, 852);
        assert_eq!(portrait.bezel_px.1, 106 + 18);
        let left_margin = portrait.bezel_px.0;
        let right_margin = 1280 - portrait.bezel_px.2;
        assert!((left_margin - right_margin).abs() <= 1);
        assert!(!portrait.show_frame);
        assert!(!portrait.show_handles);
        assert_eq!(
            portrait.hit_test_handle(portrait.bezel_px.2 + 2, portrait.bezel_px.1 + 10),
            None
        );

        // With device frame toggled on
        st.show_device_frame = true;
        let framed = compute_device_stage_layout((0, 106, 1280, 800), 1.0, &st).unwrap();
        assert!(framed.show_frame);
        assert!(framed.viewport_px.0 > framed.bezel_px.0);
        assert!(framed.viewport_px.1 > framed.bezel_px.1);

        st.viewport_rotated = true;
        let landscape = compute_device_stage_layout((0, 106, 1280, 800), 1.0, &st).unwrap();
        assert_eq!(landscape.logical_w, 852);
        assert_eq!(landscape.logical_h, 393);
        assert!(landscape.rotated);
        assert!(st.badge_text().unwrap().contains("↻"));

        st.viewport = Some(ViewportPreset::Desktop1080p);
        st.viewport_rotated = false;
        let monitor = compute_device_stage_layout((0, 106, 1280, 800), 1.0, &st).unwrap();
        assert!(monitor.render_scale < 1.0);
        assert!(monitor.bezel_px.0 >= 0 && monitor.bezel_px.2 <= 1280);
        assert!(monitor.bezel_px.3 < 800);

        let metrics: serde_json::Value =
            serde_json::from_str(&st.cdp_metrics_json(monitor.render_scale).unwrap()).unwrap();
        assert_eq!(metrics["width"], 1920);
        assert_eq!(metrics["height"], 1080);
        assert!(metrics["scale"].as_f64().unwrap() < 1.0);
    }
}
