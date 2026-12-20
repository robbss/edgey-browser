use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFrameKind {
    PhoneIPhone,
    PhonePixel,
    Tablet,
    Monitor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewportScaleMode {
    #[default]
    Fit,
    Percent(u16),
}

impl ViewportScaleMode {
    pub fn next(self) -> Self {
        match self {
            ViewportScaleMode::Fit => ViewportScaleMode::Percent(100),
            ViewportScaleMode::Percent(100) => ViewportScaleMode::Percent(75),
            ViewportScaleMode::Percent(75) => ViewportScaleMode::Percent(50),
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
    IPhone15Pro,
    Pixel8,
    IPadAir,
    Desktop1080p,
    Desktop1440p,
}

impl ViewportPreset {
    pub const ALL: &'static [ViewportPreset] = &[
        ViewportPreset::IPhone15Pro,
        ViewportPreset::Pixel8,
        ViewportPreset::IPadAir,
        ViewportPreset::Desktop1080p,
        ViewportPreset::Desktop1440p,
    ];

    pub fn key(self) -> &'static str {
        match self {
            ViewportPreset::IPhone15Pro => "iphone",
            ViewportPreset::Pixel8 => "pixel",
            ViewportPreset::IPadAir => "ipad",
            ViewportPreset::Desktop1080p => "1080p",
            ViewportPreset::Desktop1440p => "1440p",
        }
    }

    pub fn frame_kind(self) -> DeviceFrameKind {
        match self {
            ViewportPreset::IPhone15Pro => DeviceFrameKind::PhoneIPhone,
            ViewportPreset::Pixel8 => DeviceFrameKind::PhonePixel,
            ViewportPreset::IPadAir => DeviceFrameKind::Tablet,
            ViewportPreset::Desktop1080p | ViewportPreset::Desktop1440p => DeviceFrameKind::Monitor,
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "iphone" | "iphone15" | "iphone_15_pro" | "mobile" => Some(ViewportPreset::IPhone15Pro),
            "pixel" | "pixel8" | "pixel_8" | "android" => Some(ViewportPreset::Pixel8),
            "ipad" | "ipad_air" | "tablet" => Some(ViewportPreset::IPadAir),
            "1080p" | "desktop_1080p" | "fhd" => Some(ViewportPreset::Desktop1080p),
            "1440p" | "desktop_1440p" | "qhd" => Some(ViewportPreset::Desktop1440p),
            _ => None,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            ViewportPreset::IPhone15Pro => "iPhone",
            ViewportPreset::Pixel8 => "Pixel",
            ViewportPreset::IPadAir => "iPad",
            ViewportPreset::Desktop1080p => "1080p",
            ViewportPreset::Desktop1440p => "1440p",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            ViewportPreset::IPhone15Pro => "iPhone 15 Pro (393×852)",
            ViewportPreset::Pixel8 => "Pixel 8 (412×915)",
            ViewportPreset::IPadAir => "iPad Air (820×1180)",
            ViewportPreset::Desktop1080p => "Desktop 1080p (1920×1080)",
            ViewportPreset::Desktop1440p => "Desktop 1440p (2560×1440)",
        }
    }

    pub fn model_name(self) -> &'static str {
        match self {
            ViewportPreset::IPhone15Pro => "iPhone 15 Pro",
            ViewportPreset::Pixel8 => "Pixel 8",
            ViewportPreset::IPadAir => "iPad Air",
            ViewportPreset::Desktop1080p => "Desktop 1080p",
            ViewportPreset::Desktop1440p => "Desktop 1440p",
        }
    }

    pub fn dimensions(self) -> (u32, u32, f64, bool) {
        match self {
            ViewportPreset::IPhone15Pro => (393, 852, 3.0, true),
            ViewportPreset::Pixel8 => (412, 915, 2.625, true),
            ViewportPreset::IPadAir => (820, 1180, 2.0, true),
            ViewportPreset::Desktop1080p => (1920, 1080, 1.0, false),
            ViewportPreset::Desktop1440p => (2560, 1440, 1.0, false),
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
    Fast3G,
    Slow3G,
    Offline,
}

impl NetworkPreset {
    pub const ALL: &'static [NetworkPreset] = &[
        NetworkPreset::Fast3G,
        NetworkPreset::Slow3G,
        NetworkPreset::Offline,
    ];

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "fast_3g" | "fast3g" | "3g" => Some(NetworkPreset::Fast3G),
            "slow_3g" | "slow3g" => Some(NetworkPreset::Slow3G),
            "offline" => Some(NetworkPreset::Offline),
            _ => None,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            NetworkPreset::Fast3G => "Fast 3G",
            NetworkPreset::Slow3G => "Slow 3G",
            NetworkPreset::Offline => "Offline",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            NetworkPreset::Fast3G => "Fast 3G (1.6 Mbps, 150ms)",
            NetworkPreset::Slow3G => "Slow 3G (500 Kbps, 400ms)",
            NetworkPreset::Offline => "Offline",
        }
    }

    pub fn cdp_conditions_json(preset: Option<Self>) -> String {
        match preset {
            None => r#"{"offline":false,"latency":0,"downloadThroughput":-1,"uploadThroughput":-1}"#
                .to_string(),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabDevState {
    pub viewport: Option<ViewportPreset>,
    pub viewport_rotated: bool,
    pub viewport_scale_mode: ViewportScaleMode,
    pub show_device_frame: bool,
    pub network: Option<NetworkPreset>,
    pub disable_cache: bool,
}

impl Default for TabDevState {
    fn default() -> Self {
        Self {
            viewport: None,
            viewport_rotated: false,
            viewport_scale_mode: ViewportScaleMode::Fit,
            show_device_frame: true,
            network: None,
            disable_cache: false,
        }
    }
}

impl TabDevState {
    pub fn is_active(&self) -> bool {
        self.viewport.is_some() || self.network.is_some() || self.disable_cache
    }

    pub fn effective_viewport_dims(&self) -> Option<(u32, u32, f64, bool)> {
        let vp = self.viewport?;
        let (w, h, dpr, mobile) = vp.dimensions();
        if self.viewport_rotated && vp.frame_kind() != DeviceFrameKind::Monitor {
            Some((h, w, dpr, mobile))
        } else {
            Some((w, h, dpr, mobile))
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
            if self.viewport_rotated && vp.frame_kind() != DeviceFrameKind::Monitor {
                parts.push(format!("{} ↻", vp.short_label()));
            } else {
                parts.push(vp.short_label().to_string());
            }
        }
        if let Some(net) = self.network {
            parts.push(net.short_label().to_string());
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
    pub logical_w: u32,
    pub logical_h: u32,
    pub dpr: f64,
    pub render_scale: f64,
    pub viewport_px: (i32, i32, i32, i32), // (left, top, right, bottom)
    pub bezel_px: (i32, i32, i32, i32),    // (left, top, right, bottom)
    pub bezel_radius_px: i32,
    pub stage_px: (i32, i32, i32, i32),
}

pub fn compute_device_stage_layout(
    stage_px: (i32, i32, i32, i32),
    dpi_scale: f32,
    dev: &TabDevState,
) -> Option<DeviceStageLayout> {
    let preset = dev.viewport?;
    let frame_kind = preset.frame_kind();
    let rotated = dev.viewport_rotated && frame_kind != DeviceFrameKind::Monitor;
    let (logical_w, logical_h, dpr, _) = dev.effective_viewport_dims()?;
    let scale = dpi_scale.max(0.5);

    let stage_w_px = (stage_px.2 - stage_px.0).max(1);
    let stage_h_px = (stage_px.3 - stage_px.1).max(1);
    let stage_w_dip = stage_w_px as f32 / scale;
    let stage_h_dip = stage_h_px as f32 / scale;

    let (bl, bt, br, bb, radius_dip): (f32, f32, f32, f32, f32) = if !dev.show_device_frame {
        (2.0, 2.0, 2.0, 2.0, 6.0)
    } else {
        match (frame_kind, rotated) {
            (DeviceFrameKind::PhoneIPhone | DeviceFrameKind::PhonePixel, false) => {
                (11.0, 28.0, 11.0, 24.0, 30.0)
            }
            (DeviceFrameKind::PhoneIPhone | DeviceFrameKind::PhonePixel, true) => {
                (28.0, 11.0, 24.0, 11.0, 30.0)
            }
            (DeviceFrameKind::Tablet, false) => (14.0, 18.0, 14.0, 14.0, 20.0),
            (DeviceFrameKind::Tablet, true) => (18.0, 14.0, 14.0, 14.0, 20.0),
            (DeviceFrameKind::Monitor, _) => (10.0, 12.0, 10.0, 18.0, 10.0),
        }
    };

    let stand_dip = if dev.show_device_frame && frame_kind == DeviceFrameKind::Monitor {
        28.0
    } else {
        0.0
    };
    let footer_dip = 36.0;
    let pad_x = 34.0;
    let pad_top = 24.0;
    let pad_bottom = 20.0 + stand_dip + footer_dip;

    let avail_w = (stage_w_dip - pad_x * 2.0 - bl - br).max(160.0);
    let avail_h = (stage_h_dip - pad_top - pad_bottom - bt - bb).max(160.0);

    let max_fit = (avail_w / logical_w as f32)
        .min(avail_h / logical_h as f32)
        .clamp(0.15, 1.5);

    let render_scale = match dev.viewport_scale_mode {
        ViewportScaleMode::Fit => max_fit.min(1.0),
        ViewportScaleMode::Percent(p) => (p as f32 / 100.0).min(max_fit).max(0.15),
    } as f64;

    let screen_w_px = (logical_w as f32 * render_scale as f32 * scale).round().max(120.0) as i32;
    let screen_h_px = (logical_h as f32 * render_scale as f32 * scale).round().max(120.0) as i32;

    let bl_px = (bl * scale).round() as i32;
    let bt_px = (bt * scale).round() as i32;
    let br_px = (br * scale).round() as i32;
    let bb_px = (bb * scale).round() as i32;

    let bezel_w_px = screen_w_px + bl_px + br_px;
    let bezel_h_px = screen_h_px + bt_px + bb_px;

    let reserved_footer_px = ((stand_dip + footer_dip) * scale).round() as i32;
    let usable_h_px = (stage_h_px - reserved_footer_px).max(bezel_h_px);

    let bezel_left = stage_px.0 + ((stage_w_px - bezel_w_px) / 2).max(0);
    let bezel_top = stage_px.1 + ((usable_h_px - bezel_h_px) / 2).max((8.0 * scale).round() as i32);
    let bezel_right = bezel_left + bezel_w_px;
    let bezel_bottom = bezel_top + bezel_h_px;

    let viewport_px = (
        bezel_left + bl_px,
        bezel_top + bt_px,
        bezel_left + bl_px + screen_w_px,
        bezel_top + bt_px + screen_h_px,
    );

    Some(DeviceStageLayout {
        preset,
        frame_kind,
        rotated,
        show_frame: dev.show_device_frame,
        logical_w,
        logical_h,
        dpr,
        render_scale,
        viewport_px,
        bezel_px: (bezel_left, bezel_top, bezel_right, bezel_bottom),
        bezel_radius_px: (radius_dip * scale).round() as i32,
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
        assert_eq!(ViewportPreset::from_key("iphone"), Some(ViewportPreset::IPhone15Pro));
        assert_eq!(ViewportPreset::from_key("1080p"), Some(ViewportPreset::Desktop1080p));
        assert_eq!(ViewportPreset::from_key("unknown"), None);
        assert!(ViewportPreset::IPhone15Pro.is_mobile());
        assert!(!ViewportPreset::Desktop1080p.is_mobile());

        let json: serde_json::Value =
            serde_json::from_str(&ViewportPreset::IPhone15Pro.cdp_metrics_json()).unwrap();
        assert_eq!(json["width"], 393);
        assert_eq!(json["height"], 852);
        assert_eq!(json["mobile"], true);
    }

    #[test]
    fn network_presets_and_cdp_json() {
        assert_eq!(NetworkPreset::from_key("slow_3g"), Some(NetworkPreset::Slow3G));
        assert_eq!(NetworkPreset::from_key("offline"), Some(NetworkPreset::Offline));

        let off: serde_json::Value =
            serde_json::from_str(&NetworkPreset::cdp_conditions_json(Some(NetworkPreset::Offline)))
                .unwrap();
        assert_eq!(off["offline"], true);
        assert_eq!(off["downloadThroughput"], 0);

        let online: serde_json::Value =
            serde_json::from_str(&NetworkPreset::cdp_conditions_json(None)).unwrap();
        assert_eq!(online["offline"], false);
        assert_eq!(online["downloadThroughput"], -1);
    }

    #[test]
    fn tab_dev_state_badge_and_localhost() {
        let mut st = TabDevState::default();
        assert!(!st.is_active());
        assert_eq!(st.badge_text(), None);

        st.viewport = Some(ViewportPreset::IPadAir);
        st.network = Some(NetworkPreset::Slow3G);
        st.disable_cache = true;
        assert!(st.is_active());
        assert_eq!(st.badge_text().as_deref(), Some("iPad · Slow 3G · No Cache"));

        assert!(is_localhost_url("http://localhost:3000/app"));
        assert!(is_localhost_url("https://127.0.0.1:8443/"));
        assert!(is_localhost_url("http://[::1]:5173/"));
        assert!(!is_localhost_url("https://example.com/localhost"));
        assert!(!is_localhost_url("edgey://settings"));
    }

    #[test]
    fn device_stage_layout_centers_rotates_and_autofits() {
        let mut st = TabDevState::default();
        assert!(st.show_device_frame);
        assert!(compute_device_stage_layout((0, 112, 1280, 800), 1.0, &st).is_none());

        st.viewport = Some(ViewportPreset::IPhone15Pro);
        let portrait = compute_device_stage_layout((0, 112, 1280, 800), 1.0, &st).unwrap();
        assert_eq!(portrait.logical_w, 393);
        assert_eq!(portrait.logical_h, 852);
        let left_margin = portrait.bezel_px.0;
        let right_margin = 1280 - portrait.bezel_px.2;
        assert!((left_margin - right_margin).abs() <= 1);
        assert!(portrait.viewport_px.0 > portrait.bezel_px.0);
        assert!(portrait.viewport_px.1 > portrait.bezel_px.1);

        st.viewport_rotated = true;
        let landscape = compute_device_stage_layout((0, 112, 1280, 800), 1.0, &st).unwrap();
        assert_eq!(landscape.logical_w, 852);
        assert_eq!(landscape.logical_h, 393);
        assert!(landscape.rotated);
        assert!(st.badge_text().unwrap().contains("↻"));

        st.viewport = Some(ViewportPreset::Desktop1080p);
        st.viewport_rotated = false;
        let monitor = compute_device_stage_layout((0, 112, 1280, 800), 1.0, &st).unwrap();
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
