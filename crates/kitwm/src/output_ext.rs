//! Output/presentation model modelled on Hyprland's monitor layer.

#![allow(dead_code)]

use std::time::Duration;

pub const MIN_SCALE: f32 = 0.5;

pub const MAX_SCALE: f32 = 4.0;

pub const SCALE_DENOMINATOR: f32 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutputMode {
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub preferred: bool,
}

#[must_use]
pub fn mode_from(size: (u32, u32), refresh_mhz: u32) -> OutputMode {
    OutputMode {
        width: size.0.max(1),
        height: size.1.max(1),
        refresh_mhz,
        preferred: false,
    }
}

impl OutputMode {
    #[must_use]
    pub fn new(width: u32, height: u32, refresh_mhz: u32, preferred: bool) -> Self {
        OutputMode {
            width: width.max(1),
            height: height.max(1),
            refresh_mhz,
            preferred,
        }
    }

    #[must_use]
    pub fn from_hz(width: u32, height: u32, hz: f32, preferred: bool) -> Self {
        let refresh_mhz = if hz.is_finite() && hz > 0.0 {
            (hz * 1000.0).round() as u32
        } else {
            0
        };
        Self::new(width, height, refresh_mhz, preferred)
    }

    #[must_use]
    pub fn refresh_hz(&self) -> f32 {
        self.refresh_mhz as f32 / 1000.0
    }

    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OutputTransform {
    #[default]
    Normal,
    Rotated90,
    Rotated180,
    Rotated270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl OutputTransform {
    #[must_use]
    pub fn wl_value(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::Rotated90 => 1,
            Self::Rotated180 => 2,
            Self::Rotated270 => 3,
            Self::Flipped => 4,
            Self::Flipped90 => 5,
            Self::Flipped180 => 6,
            Self::Flipped270 => 7,
        }
    }

    #[must_use]
    pub fn from_wl_value(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::Normal,
            1 => Self::Rotated90,
            2 => Self::Rotated180,
            3 => Self::Rotated270,
            4 => Self::Flipped,
            5 => Self::Flipped90,
            6 => Self::Flipped180,
            7 => Self::Flipped270,
            _ => return None,
        })
    }

    #[must_use]
    pub fn swaps_axes(self) -> bool {
        self.wl_value() % 2 == 1
    }

    #[must_use]
    pub fn to_smithay(self) -> smithay::utils::Transform {
        use smithay::utils::Transform as T;
        match self {
            Self::Normal => T::Normal,
            Self::Rotated90 => T::_90,
            Self::Rotated180 => T::_180,
            Self::Rotated270 => T::_270,
            Self::Flipped => T::Flipped,
            Self::Flipped90 => T::Flipped90,
            Self::Flipped180 => T::Flipped180,
            Self::Flipped270 => T::Flipped270,
        }
    }

    #[must_use]
    pub fn from_smithay(transform: smithay::utils::Transform) -> Self {
        use smithay::utils::Transform as T;
        match transform {
            T::Normal => Self::Normal,
            T::_90 => Self::Rotated90,
            T::_180 => Self::Rotated180,
            T::_270 => Self::Rotated270,
            T::Flipped => Self::Flipped,
            T::Flipped90 => Self::Flipped90,
            T::Flipped180 => Self::Flipped180,
            T::Flipped270 => Self::Flipped270,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Vrr {
    #[default]
    Off,
    On,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Dpms {
    #[default]
    On,
    Off,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OutputError {
    EmptyName,
    NoModes(String),
    ModeIndexOutOfRange { output: String, index: usize, modes: usize },
    InvalidScale { output: String, scale: f32 },
    DuplicateName(String),
    UnknownMirrorSource { output: String, source: String },
    SelfMirror(String),

    MirrorChain { output: String, source: String },
}

impl std::fmt::Display for OutputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => write!(f, "output has an empty name"),
            Self::NoModes(name) => write!(f, "output {name:?} has no modes"),
            Self::ModeIndexOutOfRange { output, index, modes } => {
                write!(f, "output {output:?} mode index {index} out of range ({modes} modes)")
            }
            Self::InvalidScale { output, scale } => {
                write!(f, "output {output:?} scale {scale} outside {MIN_SCALE}..={MAX_SCALE}")
            }
            Self::DuplicateName(name) => write!(f, "duplicate output name {name:?}"),
            Self::UnknownMirrorSource { output, source } => {
                write!(f, "output {output:?} mirrors unknown output {source:?}")
            }
            Self::SelfMirror(name) => write!(f, "output {name:?} cannot mirror itself"),
            Self::MirrorChain { output, source } => {
                write!(f, "output {output:?} cannot mirror {source:?}: source is itself a mirror")
            }
        }
    }
}

impl std::error::Error for OutputError {}

fn is_integral(value: f64) -> bool {
    (value - value.round()).abs() < 1e-6
}

#[must_use]
pub fn clean_scale(pixel_size: (u32, u32), requested: f32) -> Option<f32> {
    if !requested.is_finite() || requested <= 0.0 || pixel_size.0 == 0 || pixel_size.1 == 0 {
        return None;
    }

    let (w, h) = (pixel_size.0 as f64, pixel_size.1 as f64);
    let requested = requested as f64;
    if is_integral(w / requested) && is_integral(h / requested) {
        return Some(requested as f32);
    }
    let steps = (requested * SCALE_DENOMINATOR as f64).round();
    if steps > 0.0
        && is_integral(w * SCALE_DENOMINATOR as f64 / steps)
        && is_integral(h * SCALE_DENOMINATOR as f64 / steps)
    {
        return Some((steps / SCALE_DENOMINATOR as f64) as f32);
    }
    None
}

#[must_use]
pub fn sanitize_scale(_pixel_size: (u32, u32), requested: f32) -> f32 {
    if !requested.is_finite() || requested <= 0.0 {
        return 1.0;
    }
    let clamped = requested.clamp(MIN_SCALE, MAX_SCALE);
    (clamped * SCALE_DENOMINATOR).round() / SCALE_DENOMINATOR
}

#[must_use]
pub fn transformed_size(mode: &OutputMode, transform: OutputTransform) -> (u32, u32) {
    if transform.swaps_axes() {
        (mode.height, mode.width)
    } else {
        (mode.width, mode.height)
    }
}

#[must_use]
pub fn effective_size(mode: &OutputMode, scale: f32) -> (i32, i32) {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    (
        ((mode.width as f32 / scale).round() as i32).max(1),
        ((mode.height as f32 / scale).round() as i32).max(1),
    )
}

#[must_use]
pub fn logical_size_for(mode: &OutputMode, scale: f32, transform: OutputTransform) -> (i32, i32) {
    let (w, h) = transformed_size(mode, transform);
    let swapped = OutputMode {
        width: w,
        height: h,
        ..*mode
    };
    effective_size(&swapped, scale)
}

#[derive(Clone, Debug)]
pub struct OutputInfo {
    pub name: String,
    pub modes: Vec<OutputMode>,
    pub current_mode: Option<usize>,
    pub scale: f32,
    pub transform: OutputTransform,
    pub position: (i32, i32),
    pub vrr: Vrr,
    pub dpms: Dpms,

    pub mirror_source: Option<String>,

    pub tearing_allowed: bool,
}

impl Default for OutputInfo {
    fn default() -> Self {
        Self {
            name: String::new(),
            modes: Vec::new(),
            current_mode: None,
            scale: 1.0,
            transform: OutputTransform::Normal,
            position: (0, 0),
            vrr: Vrr::Off,
            dpms: Dpms::On,
            mirror_source: None,
            tearing_allowed: false,
        }
    }
}

impl OutputInfo {

    #[must_use]
    pub fn new(name: impl Into<String>, modes: Vec<OutputMode>) -> Self {
        let mut output = Self {
            current_mode: None,
            modes,
            ..Self::default()
        };
        output.name = name.into();
        output.current_mode = output.preferred_mode_index();
        output
    }

    #[must_use]
    pub fn current_mode(&self) -> Option<&OutputMode> {
        self.current_mode.and_then(|i| self.modes.get(i))
    }

    #[must_use]
    pub fn preferred_mode_index(&self) -> Option<usize> {
        self.modes
            .iter()
            .position(|mode| mode.preferred)
            .or_else(|| (!self.modes.is_empty()).then_some(0))
    }

    pub fn select_preferred_mode(&mut self) -> Option<usize> {
        self.current_mode = self.preferred_mode_index();
        self.current_mode
    }

    pub fn select_mode(&mut self, width: u32, height: u32, refresh_mhz: u32) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (index, mode) in self.modes.iter().enumerate() {
            if mode.width != width || mode.height != height {
                continue;
            }
            best = Some(match best {
                None => index,
                Some(current) => {
                    let chosen = &self.modes[current];
                    let cand_dist = mode.refresh_mhz.abs_diff(refresh_mhz);
                    let cur_dist = chosen.refresh_mhz.abs_diff(refresh_mhz);
                    if cand_dist < cur_dist || (cand_dist == cur_dist && mode.preferred && !chosen.preferred) {
                        index
                    } else {
                        current
                    }
                }
            });
        }
        if best.is_some() {
            self.current_mode = best;
        }
        best
    }

    #[must_use]
    pub fn refresh_hz(&self) -> f32 {
        self.current_mode().map_or(0.0, OutputMode::refresh_hz)
    }

    #[must_use]
    pub fn frame_interval(&self) -> Duration {
        let mhz = self.current_mode().map_or(0, |mode| mode.refresh_mhz) as u64;
        if mhz == 0 {
            return Duration::ZERO;
        }

        Duration::from_nanos((1_000_000_000_000 + mhz - 1) / mhz)
    }

    #[must_use]
    pub fn logical_size(&self) -> Option<(i32, i32)> {
        self.current_mode()
            .map(|mode| logical_size_for(mode, self.scale, self.transform))
    }

    #[must_use]
    pub fn transformed_size(&self) -> Option<(u32, u32)> {
        self.current_mode()
            .map(|mode| transformed_size(mode, self.transform))
    }

    pub fn set_scale(&mut self, requested: f32) -> f32 {
        let pixel = self.current_mode().map_or((0, 0), OutputMode::size);
        self.scale = sanitize_scale(pixel, requested);
        self.scale
    }

    #[must_use]
    pub fn is_mirror(&self) -> bool {
        self.mirror_source.is_some()
    }

    pub fn validate(&self) -> Result<(), OutputError> {
        if self.name.is_empty() {
            return Err(OutputError::EmptyName);
        }
        if self.modes.is_empty() {
            return Err(OutputError::NoModes(self.name.clone()));
        }
        if let Some(index) = self.current_mode {
            if index >= self.modes.len() {
                return Err(OutputError::ModeIndexOutOfRange {
                    output: self.name.clone(),
                    index,
                    modes: self.modes.len(),
                });
            }
        }
        if !self.scale.is_finite() || !(MIN_SCALE..=MAX_SCALE).contains(&self.scale) {
            return Err(OutputError::InvalidScale {
                output: self.name.clone(),
                scale: self.scale,
            });
        }
        if self.mirror_source.as_deref() == Some(self.name.as_str()) {
            return Err(OutputError::SelfMirror(self.name.clone()));
        }
        Ok(())
    }
}

pub fn validate_outputs(outputs: &[OutputInfo]) -> Result<(), OutputError> {
    for output in outputs {
        output.validate()?;
    }
    for (index, output) in outputs.iter().enumerate() {
        if outputs[..index].iter().any(|other| other.name == output.name) {
            return Err(OutputError::DuplicateName(output.name.clone()));
        }
    }
    for output in outputs {
        let Some(source_name) = output.mirror_source.as_deref() else {
            continue;
        };
        let Some(source) = outputs.iter().find(|other| other.name == source_name) else {
            return Err(OutputError::UnknownMirrorSource {
                output: output.name.clone(),
                source: source_name.to_string(),
            });
        };
        if source.is_mirror() {
            return Err(OutputError::MirrorChain {
                output: output.name.clone(),
                source: source_name.to_string(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(w: u32, h: u32, mhz: u32, preferred: bool) -> OutputMode {
        OutputMode::new(w, h, mhz, preferred)
    }

    fn panel() -> OutputInfo {
        OutputInfo::new(
            "eDP-1",
            vec![
                mode(1920, 1080, 60_000, false),
                mode(1920, 1080, 120_000, true),
                mode(2560, 1440, 144_000, false),
            ],
        )
    }

    #[test]
    fn new_selects_preferred_mode() {
        let output = panel();
        assert_eq!(output.current_mode, Some(1));
        assert_eq!(output.current_mode().map(OutputMode::size), Some((1920, 1080)));
    }

    #[test]
    fn select_mode_prefers_exact_size_then_closest_refresh() {
        let mut output = panel();
        assert_eq!(output.select_mode(1920, 1080, 119_000), Some(1));
        assert_eq!(output.select_mode(1920, 1080, 59_000), Some(0));
        assert_eq!(output.select_mode(1280, 720, 60_000), None);

        assert_eq!(output.current_mode, Some(0));
    }

    #[test]
    fn mode_from_builds_non_preferred_mode() {
        let mode = mode_from((1920, 1080), 120_000);
        assert_eq!(mode.size(), (1920, 1080));
        assert_eq!(mode.refresh_mhz, 120_000);
        assert!(!mode.preferred);
    }

    #[test]
    fn mhz_hz_conversion_round_trips() {
        assert_eq!(mode(1920, 1080, 120_000, false).refresh_hz(), 120.0);
        assert_eq!(OutputMode::from_hz(1920, 1080, 120.0, false).refresh_mhz, 120_000);
        let ntsc = OutputMode::from_hz(1920, 1080, 59.94, false);
        assert_eq!(ntsc.refresh_mhz, 59_940);
        assert!((ntsc.refresh_hz() - 59.94).abs() < 0.001);
        assert_eq!(OutputMode::from_hz(1920, 1080, f32::NAN, false).refresh_mhz, 0);
    }

    #[test]
    fn effective_size_rounds_like_hyprland() {
        let full_hd = mode(1920, 1080, 120_000, true);
        assert_eq!(effective_size(&full_hd, 1.0), (1920, 1080));
        assert_eq!(effective_size(&full_hd, 1.25), (1536, 864));
        assert_eq!(effective_size(&full_hd, 1.5), (1280, 720));
        assert_eq!(effective_size(&full_hd, 2.0), (960, 540));

        assert_eq!(effective_size(&full_hd, 1.07), (1794, 1009));

        assert_eq!(effective_size(&full_hd, 0.0), (1920, 1080));
        assert_eq!(effective_size(&full_hd, f32::NAN), (1920, 1080));
    }

    #[test]
    fn transform_swaps_axes_before_scaling() {
        let mut output = panel();
        output.transform = OutputTransform::Rotated90;
        output.scale = 2.0;
        assert_eq!(output.transformed_size(), Some((1080, 1920)));
        assert_eq!(output.logical_size(), Some((540, 960)));
    }

    #[test]
    fn transform_wl_values_round_trip() {
        for value in 0..8 {
            let transform = OutputTransform::from_wl_value(value).unwrap();
            assert_eq!(transform.wl_value(), value);
            assert_eq!(transform.swaps_axes(), value % 2 == 1);
            assert_eq!(OutputTransform::from_smithay(transform.to_smithay()), transform);
        }
        assert_eq!(OutputTransform::from_wl_value(8), None);
    }

    #[test]
    fn clean_scale_matches_hyprland_rules() {

        assert_eq!(clean_scale((1920, 1080), 1.25), Some(1.25));
        assert_eq!(clean_scale((2560, 1600), 0.3125), Some(0.3125));

        let snapped = clean_scale((2560, 1600), 1.07).unwrap();
        assert!((snapped - 128.0 / 120.0).abs() < 1e-6);

        assert_eq!(clean_scale((2560, 1600), 1.1), None);
        assert_eq!(clean_scale((1920, 1080), 0.0), None);
        assert_eq!(clean_scale((0, 1080), 1.0), None);
    }

    #[test]
    fn sanitize_scale_clamps_and_snaps() {
        assert_eq!(sanitize_scale((1920, 1080), 1.0), 1.0);
        assert_eq!(sanitize_scale((1920, 1080), 1.5), 1.5);
        assert_eq!(sanitize_scale((1920, 1080), 999.0), MAX_SCALE);
        assert_eq!(sanitize_scale((1920, 1080), 0.01), MIN_SCALE);
        assert_eq!(sanitize_scale((1920, 1080), f32::NAN), 1.0);
        assert_eq!(sanitize_scale((1920, 1080), -2.0), 1.0);

        assert!((sanitize_scale((1920, 1080), 0.95) - 114.0 / 120.0).abs() < 1e-6);
        assert!((sanitize_scale((1920, 1080), 0.90) - 108.0 / 120.0).abs() < 1e-6);
        assert!((sanitize_scale((1920, 1080), 0.85) - 102.0 / 120.0).abs() < 1e-6);
        let applied = sanitize_scale((2560, 1600), 1.1);
        assert!((applied - 132.0 / 120.0).abs() < 1e-6);
    }

    #[test]
    fn set_scale_applies_sanitized_value() {
        let mut output = panel();
        assert_eq!(output.set_scale(999.0), MAX_SCALE);
        assert_eq!(output.set_scale(1.25), 1.25);
        assert_eq!(output.logical_size(), Some((1536, 864)));
    }

    #[test]
    fn frame_interval_uses_mhz() {
        let output = panel();
        assert_eq!(output.refresh_hz(), 120.0);
        assert_eq!(output.frame_interval(), Duration::from_nanos(8_333_334));
        let mut slow = panel();
        slow.select_mode(1920, 1080, 60_000);
        assert_eq!(slow.frame_interval(), Duration::from_nanos(16_666_667));
    }

    #[test]
    fn validate_rejects_bad_mode_index_and_scale() {
        let mut output = panel();
        output.current_mode = Some(99);
        assert_eq!(
            output.validate(),
            Err(OutputError::ModeIndexOutOfRange {
                output: "eDP-1".into(),
                index: 99,
                modes: 3,
            })
        );
        let mut output = panel();
        output.scale = 9.0;
        assert!(matches!(output.validate(), Err(OutputError::InvalidScale { .. })));
        assert!(panel().validate().is_ok());
    }

    #[test]
    fn validate_outputs_checks_names_and_mirrors() {
        let mut mirror = panel();
        mirror.name = "HDMI-A-1".into();
        mirror.mirror_source = Some("eDP-1".into());
        assert!(validate_outputs(&[panel(), mirror.clone()]).is_ok());

        let mut orphan = mirror.clone();
        orphan.mirror_source = Some("DP-9".into());
        assert!(matches!(
            validate_outputs(&[panel(), orphan]),
            Err(OutputError::UnknownMirrorSource { .. })
        ));

        let mut selfish = panel();
        selfish.mirror_source = Some("eDP-1".into());
        assert_eq!(
            validate_outputs(&[selfish]),
            Err(OutputError::SelfMirror("eDP-1".into()))
        );

        let mut chained = panel();
        chained.name = "DP-1".into();
        chained.mirror_source = Some("HDMI-A-1".into());
        assert!(matches!(
            validate_outputs(&[panel(), mirror, chained]),
            Err(OutputError::MirrorChain { .. })
        ));

        assert_eq!(
            validate_outputs(&[panel(), panel()]),
            Err(OutputError::DuplicateName("eDP-1".into()))
        );
    }

    #[test]
    fn defaults_are_sane_for_a_fresh_output() {
        let output = OutputInfo::default();
        assert_eq!(output.scale, 1.0);
        assert_eq!(output.transform, OutputTransform::Normal);
        assert_eq!(output.vrr, Vrr::Off);
        assert_eq!(output.dpms, Dpms::On);
        assert!(!output.tearing_allowed);
        assert_eq!(output.logical_size(), None);
        assert_eq!(OutputInfo::new("x", vec![]).current_mode, None);
    }
}
