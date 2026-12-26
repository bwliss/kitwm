//! Hyprland-style window rules and layout semantics (pure logic.

#![allow(dead_code)]

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    message: String,
}

impl ParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

type Result<T> = std::result::Result<T, ParseError>;

#[derive(Clone, Debug, PartialEq)]
pub enum Dim {

    Px(i32),

    Percent(f32),

    Expr(String),
}

impl Dim {

    #[must_use]
    pub fn resolve(&self, work_area_len: i32) -> Option<i32> {
        match self {
            Self::Px(px) => Some(*px),
            Self::Percent(pct) => {
                Some((work_area_len as f64 * f64::from(*pct) / 100.0).round() as i32)
            }
            Self::Expr(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vec2Dim {

    pub x: Dim,

    pub y: Dim,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceRef {

    Id(i32),

    Name(String),

    Special(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleInhibitMode {

    None,

    Always,

    Focus,

    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpacityRule {

    pub active: f32,

    pub inactive: f32,

    pub fullscreen: f32,

    pub overridden: [bool; 3],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BorderColorRule {

    pub active: Vec<[f32; 3]>,

    pub inactive: Vec<[f32; 3]>,

    pub active_angle_deg: Option<i32>,

    pub inactive_angle_deg: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundingRule {

    pub corners: [i32; 4],

    pub force: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FullscreenState {

    pub internal: i32,

    pub client: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RuleEffect {

    Float,

    Tile,

    Fullscreen(bool),

    Maximize(bool),

    FullscreenState(FullscreenState),

    Pin(bool),

    NoAnim(bool),

    DimAround(bool),

    IdleInhibit(IdleInhibitMode),

    Size(Vec2Dim),

    MinSize(Vec2Dim),

    MaxSize(Vec2Dim),

    Move(Vec2Dim),

    Center(bool),

    Workspace(WorkspaceRef),

    Monitor(String),

    Tag(String),

    Opacity(OpacityRule),

    BorderColor(BorderColorRule),

    Rounding(RoundingRule),

    BorderSize(i32),

    NoShadow(bool),
}

impl RuleEffect {

    #[must_use]
    pub const fn supported(&self) -> bool {
        matches!(
            self,
            Self::Float
                | Self::Tile
                | Self::Fullscreen(_)
                | Self::Maximize(_)
                | Self::Size(_)
                | Self::NoAnim(_)
                | Self::Workspace(_)
                | Self::Opacity(_)
                | Self::BorderColor(_)
                | Self::Rounding(_)
                | Self::BorderSize(_)
                | Self::NoShadow(_)
        )
    }

    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::Tile => "tile",
            Self::Fullscreen(_) => "fullscreen",
            Self::Maximize(_) => "maximize",
            Self::FullscreenState(_) => "fullscreen_state",
            Self::Pin(_) => "pin",
            Self::NoAnim(_) => "no_anim",
            Self::DimAround(_) => "dim_around",
            Self::IdleInhibit(_) => "idle_inhibit",
            Self::Size(_) => "size",
            Self::MinSize(_) => "min_size",
            Self::MaxSize(_) => "max_size",
            Self::Move(_) => "move",
            Self::Center(_) => "center",
            Self::Workspace(_) => "workspace",
            Self::Monitor(_) => "monitor",
            Self::Tag(_) => "tag",
            Self::Opacity(_) => "opacity",
            Self::BorderColor(_) => "border_color",
            Self::Rounding(_) => "rounding",
            Self::BorderSize(_) => "border_size",
            Self::NoShadow(_) => "no_shadow",
        }
    }
}

pub fn parse_effect(s: &str) -> Result<RuleEffect> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(ParseError::new("empty window rule effect"));
    }
    let mut split = trimmed.splitn(2, char::is_whitespace);
    let raw_name = split.next().unwrap_or_default();
    let rest = split.next().unwrap_or("").trim();

    let (name, bang) = match raw_name.strip_suffix('!') {
        Some(stripped) => (stripped.to_ascii_lowercase(), true),
        None => (raw_name.to_ascii_lowercase(), false),
    };
    if bang && name != "rounding" {
        return Err(ParseError::new(format!(
            "window rule effect {raw_name:?}: trailing '!' is only supported on rounding"
        )));
    }

    match name.as_str() {
        "float" => bool_arg(&name, rest).map(|on| {
            if on {
                RuleEffect::Float
            } else {
                RuleEffect::Tile
            }
        }),
        "tile" => bool_arg(&name, rest).map(|on| {
            if on {
                RuleEffect::Tile
            } else {
                RuleEffect::Float
            }
        }),
        "fullscreen" => bool_arg(&name, rest).map(RuleEffect::Fullscreen),
        "maximize" => bool_arg(&name, rest).map(RuleEffect::Maximize),
        "pin" => bool_arg(&name, rest).map(RuleEffect::Pin),
        "noanim" | "no_anim" => bool_arg(&name, rest).map(RuleEffect::NoAnim),
        "dimaround" | "dim_around" => bool_arg(&name, rest).map(RuleEffect::DimAround),
        "center" => bool_arg(&name, rest).map(RuleEffect::Center),
        "noshadow" | "no_shadow" => bool_arg(&name, rest).map(RuleEffect::NoShadow),
        "idleinhibit" | "idle_inhibit" => {
            let mode = single_token(&name, rest)?;
            parse_idle_inhibit(mode).map(RuleEffect::IdleInhibit)
        }
        "fullscreenstate" | "fullscreen_state" => {
            parse_fullscreen_state(rest).map(RuleEffect::FullscreenState)
        }
        "size" | "sizewindow" => parse_vec2(&name, rest, false).map(RuleEffect::Size),
        "minsize" | "min_size" => parse_vec2(&name, rest, false).map(RuleEffect::MinSize),
        "maxsize" | "max_size" => parse_vec2(&name, rest, false).map(RuleEffect::MaxSize),
        "move" | "pos" => parse_vec2(&name, rest, true).map(RuleEffect::Move),
        "workspace" => parse_workspace(single_token(&name, rest)?).map(RuleEffect::Workspace),
        "monitor" => single_token(&name, rest).map(|token| RuleEffect::Monitor(token.to_owned())),
        "tag" => single_token(&name, rest).map(|token| RuleEffect::Tag(token.to_owned())),
        "opacity" => parse_opacity(rest).map(RuleEffect::Opacity),
        "bordercolor" | "border_color" => parse_border_color(rest).map(RuleEffect::BorderColor),
        "rounding" => parse_rounding(rest, bang).map(RuleEffect::Rounding),
        "bordersize" | "border_size" => parse_border_size(rest),
        other => Err(ParseError::new(format!(
            "unknown window rule effect {other:?}"
        ))),
    }
}

fn bool_arg(name: &str, rest: &str) -> Result<bool> {
    let mut tokens = rest.split_whitespace();
    match tokens.next() {
        None => Ok(true),
        Some(token) => {
            if tokens.next().is_some() {
                return Err(ParseError::new(format!(
                    "{name} rule takes at most one boolean argument, got {rest:?}"
                )));
            }
            match token.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(true),
                "0" | "false" | "no" | "off" => Ok(false),
                _ => Err(ParseError::new(format!(
                    "{name} rule has invalid boolean {token:?} (expected 1/0, true/false, yes/no, on/off)"
                ))),
            }
        }
    }
}

fn single_token<'a>(name: &str, rest: &'a str) -> Result<&'a str> {
    let mut tokens = rest.split_whitespace();
    match (tokens.next(), tokens.next()) {
        (Some(token), None) => Ok(token),
        (Some(_), Some(_)) => Err(ParseError::new(format!(
            "{name} rule takes exactly one argument, got {rest:?}"
        ))),
        _ => Err(ParseError::new(format!("{name} rule requires an argument"))),
    }
}

fn parse_idle_inhibit(raw: &str) -> Result<IdleInhibitMode> {

    match raw {
        "none" => Ok(IdleInhibitMode::None),
        "always" => Ok(IdleInhibitMode::Always),
        "focus" => Ok(IdleInhibitMode::Focus),
        "fullscreen" => Ok(IdleInhibitMode::Fullscreen),
        other => Err(ParseError::new(format!(
            "idle_inhibit rule has unknown mode {other:?} (expected none, always, focus or fullscreen)"
        ))),
    }
}

fn parse_fullscreen_state(rest: &str) -> Result<FullscreenState> {

    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 2 {
        return Err(ParseError::new(format!(
            "fullscreen_state rule {rest:?} requires internal [client] integers"
        )));
    }
    let internal: i32 = tokens[0].parse().map_err(|_| {
        ParseError::new(format!(
            "fullscreen_state rule {rest:?} failed with: bad input in internal mode {:?}",
            tokens[0]
        ))
    })?;
    let client = match tokens.get(1) {
        Some(token) => Some(token.parse::<i32>().map_err(|_| {
            ParseError::new(format!(
                "fullscreen_state rule {rest:?} failed with: bad input in client mode {token:?}"
            ))
        })?),
        None => None,
    };
    Ok(FullscreenState { internal, client })
}

fn parse_vec2(name: &str, rest: &str, signed: bool) -> Result<Vec2Dim> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() != 2 {
        return Err(ParseError::new(format!(
            "{name} rule {rest:?} requires two whitespace-separated values (e.g. `{name} 800 600`)"
        )));
    }
    Ok(Vec2Dim {
        x: parse_dim(name, tokens[0], signed)?,
        y: parse_dim(name, tokens[1], signed)?,
    })
}

fn parse_dim(name: &str, token: &str, signed: bool) -> Result<Dim> {
    if let Some(pct) = token.strip_suffix('%') {
        let value: f32 = pct.parse().map_err(|_| {
            ParseError::new(format!("{name} rule has invalid percentage {token:?}"))
        })?;
        if !value.is_finite() || !(0.0..=100.0).contains(&value) {
            return Err(ParseError::new(format!(
                "{name} rule percentage {token:?} is out of range 0..=100"
            )));
        }
        return Ok(Dim::Percent(value));
    }
    let digits = token.strip_prefix(['-', '+']).unwrap_or(token);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        let value: i32 = token
            .parse()
            .map_err(|_| ParseError::new(format!("{name} rule value {token:?} is out of range")))?;
        if !signed && value < 0 {
            return Err(ParseError::new(format!(
                "{name} rule value {token:?} must not be negative"
            )));
        }
        return Ok(Dim::Px(value));
    }

    let valid = token
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '(')
        && token.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '.' | '+' | '-' | '*' | '/' | '(' | ')' | ',' | '%')
        });
    if valid {
        Ok(Dim::Expr(token.to_owned()))
    } else {
        Err(ParseError::new(format!(
            "{name} rule has invalid value {token:?} (integer, percentage, or expression)"
        )))
    }
}

fn parse_workspace(token: &str) -> Result<WorkspaceRef> {
    if token.starts_with('+') {
        return Err(ParseError::new(format!(
            "workspace rule {token:?}: relative workspaces (+n/-n) are not supported"
        )));
    }
    if token.starts_with('-') {
        return Err(ParseError::new(format!(
            "workspace rule {token:?}: relative/negative workspaces are not supported"
        )));
    }
    if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
        let id: i32 = token
            .parse()
            .map_err(|_| ParseError::new(format!("workspace rule {token:?} is out of range")))?;
        if id == 0 {
            return Err(ParseError::new(
                "workspace rule 0 is invalid (workspaces are 1-based)".to_owned(),
            ));
        }
        return Ok(WorkspaceRef::Id(id));
    }
    if let Some(name) = token.strip_prefix("name:") {
        if name.is_empty() {
            return Err(ParseError::new(
                "workspace name: requires a name".to_owned(),
            ));
        }
        return Ok(WorkspaceRef::Name(name.to_owned()));
    }
    if token == "special" {
        return Ok(WorkspaceRef::Special(String::new()));
    }
    if let Some(name) = token.strip_prefix("special:") {
        return Ok(WorkspaceRef::Special(name.to_owned()));
    }
    if token == "empty" {
        return Err(ParseError::new(
            "workspace rule \"empty\" is not supported".to_owned(),
        ));
    }
    Ok(WorkspaceRef::Name(token.to_owned()))
}

fn parse_opacity(rest: &str) -> Result<OpacityRule> {

    let mut alphas = [0.0f32; 3];
    let mut overridden = [false; 3];
    let mut count = 0usize;
    for token in rest.split_whitespace() {
        if token == "override" {
            if count == 0 {
                return Err(ParseError::new(format!(
                    "opacity rule {rest:?} has `override` before any alpha value"
                )));
            }
            overridden[count - 1] = true;
            continue;
        }
        let value: f32 = token.parse().map_err(|_| {
            ParseError::new(format!(
                "opacity rule {rest:?} failed with: bad input {token:?}"
            ))
        })?;
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(ParseError::new(format!(
                "opacity rule {rest:?} alpha {token:?} is out of range 0..=1"
            )));
        }
        if count >= 3 {
            return Err(ParseError::new(format!(
                "opacity rule {rest:?} failed with: more than 3 alpha values"
            )));
        }
        alphas[count] = value;
        count += 1;
    }
    if count == 0 {
        return Err(ParseError::new(
            "opacity rule requires at least one alpha value".to_owned(),
        ));
    }
    if count == 1 {
        alphas[1] = alphas[0];
        alphas[2] = alphas[0];
        overridden[1] = overridden[0];
        overridden[2] = overridden[0];
    }
    Ok(OpacityRule {
        active: alphas[0],
        inactive: alphas[1],
        fullscreen: alphas[2],
        overridden,
    })
}

fn parse_border_color(rest: &str) -> Result<BorderColorRule> {

    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(ParseError::new(
            "border_color rule requires at least one color".to_owned(),
        ));
    }
    let mut rule = BorderColorRule::default();
    if tokens.len() == 2
        && !tokens.iter().any(|t| t.contains("deg"))
        && tokens.iter().all(|t| *t != "whole_monitor")
    {
        rule.active = vec![parse_color(rest, tokens[0])?];
        rule.inactive = vec![parse_color(rest, tokens[1])?];
        return Ok(rule);
    }
    let mut active = true;
    for token in &tokens {
        if *token == "whole_monitor" {
            return Err(ParseError::new(format!(
                "border_color rule {rest:?}: `whole_monitor` is not supported in Kit"
            )));
        }
        if let Some(angle) = token.strip_suffix("deg") {
            let degrees: i32 = angle.parse().map_err(|_| {
                ParseError::new(format!(
                    "border_color rule {rest:?} has invalid angle {token:?}: bad input"
                ))
            })?;
            if active {
                rule.active_angle_deg = Some(degrees);
                active = false;
            } else {
                rule.inactive_angle_deg = Some(degrees);
            }
            continue;
        }
        let color = parse_color(rest, token)?;
        let stops = if active {
            &mut rule.active
        } else {
            &mut rule.inactive
        };
        stops.push(color);
        if stops.len() > 10 {
            return Err(ParseError::new(format!(
                "border_color rule {rest:?} has more than 10 colors in one gradient"
            )));
        }
    }
    if rule.active.is_empty() && rule.inactive.is_empty() {
        return Err(ParseError::new(format!(
            "border_color rule {rest:?} has no colors"
        )));
    }
    Ok(rule)
}

fn parse_color(raw: &str, token: &str) -> Result<[f32; 3]> {
    fn byte(hex: &str) -> Result<u32> {
        u32::from_str_radix(hex, 16)
            .map_err(|_| ParseError::new(format!("invalid hex {hex:?} in color")))
    }
    fn rgb(r: u32, g: u32, b: u32) -> [f32; 3] {
        [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
    }
    let err = || {
        ParseError::new(format!(
            "border_color rule {raw:?} has invalid color {token:?}"
        ))
    };
    if let Some(hex) = token.strip_prefix('#') {
        return match hex.len() {
            3 => Ok(rgb(
                byte(&hex[0..1]).map_err(|_| err())? * 17,
                byte(&hex[1..2]).map_err(|_| err())? * 17,
                byte(&hex[2..3]).map_err(|_| err())? * 17,
            )),
            6 => Ok(rgb(
                byte(&hex[0..2]).map_err(|_| err())?,
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
            )),
            8 => Ok(rgb(
                byte(&hex[0..2]).map_err(|_| err())?,
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
            )),
            _ => Err(err()),
        };
    }
    if let Some(hex) = token.strip_prefix("0x") {
        return match hex.len() {
            8 => Ok(rgb(
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
                byte(&hex[6..8]).map_err(|_| err())?,
            )),
            6 => Ok(rgb(
                byte(&hex[0..2]).map_err(|_| err())?,
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
            )),
            _ => Err(err()),
        };
    }
    for (prefix, parts) in [("rgba(", 4usize), ("rgb(", 3usize)] {
        if let Some(inner) = token.strip_prefix(prefix).and_then(|t| t.strip_suffix(')')) {
            let values: Vec<&str> = inner.split(',').map(str::trim).collect();
            if values.len() != parts {
                return Err(err());
            }
            let mut channels = [0u32; 3];
            for (slot, value) in channels.iter_mut().zip(&values) {
                *slot = value.parse().map_err(|_| err())?;
            }
            if parts == 4 {
                let alpha: f32 = values[3].parse().map_err(|_| err())?;
                if !alpha.is_finite() {
                    return Err(err());
                }
            }
            return Ok(rgb(channels[0], channels[1], channels[2]));
        }
    }
    if token.bytes().all(|b| b.is_ascii_digit()) && !token.is_empty() {
        let value: u32 = token.parse().map_err(|_| err())?;
        return Ok(rgb((value >> 16) & 0xFF, (value >> 8) & 0xFF, value & 0xFF));
    }
    Err(err())
}

fn parse_rounding(rest: &str, force: bool) -> Result<RoundingRule> {

    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 4 {
        return Err(ParseError::new(format!(
            "rounding rule {rest:?} requires one to four integers"
        )));
    }
    let mut values = [0i32; 4];
    for (slot, token) in values.iter_mut().zip(&tokens) {
        let stripped = if token.starts_with('+') && !token.starts_with("+-") {
            &token[1..]
        } else {
            token
        };
        let value: i32 = stripped.parse().map_err(|_| {
            ParseError::new(format!(
                "rounding rule {rest:?} has invalid integer {token:?}"
            ))
        })?;
        if value < 0 {
            return Err(ParseError::new(format!(
                "rounding rule {rest:?} must be non-negative, got {token:?}"
            )));
        }
        if value > 100 {
            return Err(ParseError::new(format!(
                "rounding rule {rest:?} must be at most 100, got {token:?}"
            )));
        }
        *slot = value;
    }
    let corners = match tokens.len() {
        1 => [values[0]; 4],
        2 => [values[0], values[1], values[0], values[1]],
        3 => [values[0], values[1], values[2], values[1]],
        _ => values,
    };
    Ok(RoundingRule { corners, force })
}

fn parse_border_size(rest: &str) -> Result<RuleEffect> {
    let token = single_token("border_size", rest)?;
    let value: i32 = token.parse().map_err(|_| {
        ParseError::new(format!(
            "border_size rule {rest:?} has invalid integer {token:?}"
        ))
    })?;
    if value < 0 {
        return Err(ParseError::new(format!(
            "border_size rule {rest:?} must not be negative"
        )));
    }
    Ok(RuleEffect::BorderSize(value))
}

#[derive(Clone, Debug, PartialEq)]
enum PatternToken {
    Lit(char),
    AnyOne,
    AnySeq,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {

    source: String,
    negative: bool,
    tokens: Vec<PatternToken>,
}

impl Pattern {

    pub fn new(pattern: &str) -> Result<Self> {
        let (negative, body) = match pattern.strip_prefix("negative:") {
            Some(rest) => (true, rest),
            None => (false, pattern),
        };
        let chars: Vec<char> = body.chars().collect();
        let mut tokens = Vec::new();
        let mut i = 0usize;

        if chars.first() == Some(&'^') {
            i = 1;
        }
        while i < chars.len() {
            let c = chars[i];
            match c {
                '*' => tokens.push(PatternToken::AnySeq),
                '?' => tokens.push(PatternToken::AnyOne),
                '.' if chars.get(i + 1) == Some(&'*') => {
                    tokens.push(PatternToken::AnySeq);
                    i += 1;
                }
                '.' => tokens.push(PatternToken::AnyOne),
                '\\' => {
                    i += 1;
                    let escaped = chars.get(i).ok_or_else(|| {
                        ParseError::new(format!("pattern {pattern:?} ends with a dangling escape"))
                    })?;
                    tokens.push(PatternToken::Lit(*escaped));
                }
                '$' if i == chars.len() - 1 => {}
                '[' | ']' | '(' | ')' | '|' | '+' | '{' | '}' | '^' | '$' => {
                    return Err(ParseError::new(format!(
                        "pattern {pattern:?}: regex construct {c:?} is not supported by the glob matcher (use *, ? and literals)"
                    )));
                }
                _ => tokens.push(PatternToken::Lit(c)),
            }
            i += 1;
        }
        Ok(Self {
            source: pattern.to_owned(),
            negative,
            tokens,
        })
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub const fn is_negative(&self) -> bool {
        self.negative
    }

    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        let text: Vec<char> = text.chars().collect();
        let (mut p, mut t) = (0usize, 0usize);
        let (mut star, mut mark) = (None::<usize>, 0usize);
        while t < text.len() {
            if p < self.tokens.len()
                && (matches!(self.tokens[p], PatternToken::AnyOne)
                    || self.tokens[p] == PatternToken::Lit(text[t]))
            {
                p += 1;
                t += 1;
            } else if p < self.tokens.len() && self.tokens[p] == PatternToken::AnySeq {
                star = Some(p);
                p += 1;
                mark = t;
            } else if let Some(star_position) = star {
                p = star_position + 1;
                mark += 1;
                t = mark;
            } else {
                return self.negative;
            }
        }
        while p < self.tokens.len() && self.tokens[p] == PatternToken::AnySeq {
            p += 1;
        }
        (p == self.tokens.len()) != self.negative
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuleMatcher {

    pub class: Option<Pattern>,

    pub title: Option<Pattern>,
}

impl RuleMatcher {

    pub fn new(class: Option<&str>, title: Option<&str>) -> Result<Self> {
        Ok(Self {
            class: class.map(Pattern::new).transpose()?,
            title: title.map(Pattern::new).transpose()?,
        })
    }

    #[must_use]
    pub fn matches(&self, class: &str, title: &str) -> bool {
        self.class.as_ref().is_none_or(|p| p.matches(class))
            && self.title.as_ref().is_none_or(|p| p.matches(title))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowRule {

    pub name: Option<String>,

    pub enabled: bool,

    pub matcher: RuleMatcher,

    pub effects: Vec<RuleEffect>,
}

impl WindowRule {

    #[must_use]
    pub fn new(matcher: RuleMatcher, effects: Vec<RuleEffect>) -> Self {
        Self {
            name: None,
            enabled: true,
            matcher,
            effects,
        }
    }
}

impl Default for WindowRule {
    fn default() -> Self {
        Self {
            name: None,
            enabled: true,
            matcher: RuleMatcher::default(),
            effects: Vec::new(),
        }
    }
}

#[must_use]
pub fn apply_rules(rules: &[WindowRule], class: &str, title: &str) -> Vec<RuleEffect> {
    let mut effects = Vec::new();
    for rule in rules {
        if rule.enabled && rule.matcher.matches(class, title) {
            effects.extend(rule.effects.iter().cloned());
        }
    }
    effects
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedEffects {

    pub floating: Option<bool>,

    pub fullscreen: Option<bool>,

    pub maximize: Option<bool>,

    pub fullscreen_state: Option<FullscreenState>,

    pub pin: Option<bool>,

    pub no_anim: Option<bool>,

    pub dim_around: Option<bool>,

    pub idle_inhibit: Option<IdleInhibitMode>,

    pub size: Option<Vec2Dim>,

    pub min_size: Option<Vec2Dim>,

    pub max_size: Option<Vec2Dim>,

    pub position: Option<Vec2Dim>,

    pub center: Option<bool>,

    pub workspace: Option<WorkspaceRef>,

    pub monitor: Option<String>,

    pub tags: Vec<String>,

    pub opacity: Option<OpacityRule>,

    pub border_color: Option<BorderColorRule>,

    pub rounding: Option<RoundingRule>,

    pub border_size: Option<i32>,

    pub shadow_enabled: Option<bool>,

    pub unsupported: Vec<RuleEffect>,
}

#[must_use]
pub fn resolve(effects: &[RuleEffect]) -> ResolvedEffects {
    let mut resolved = ResolvedEffects::default();
    for effect in effects {
        if !effect.supported() {
            resolved.unsupported.push(effect.clone());
        }
        match effect {
            RuleEffect::Float => resolved.floating = Some(true),
            RuleEffect::Tile => resolved.floating = Some(false),
            RuleEffect::Fullscreen(on) => resolved.fullscreen = Some(*on),
            RuleEffect::Maximize(on) => resolved.maximize = Some(*on),
            RuleEffect::FullscreenState(state) => resolved.fullscreen_state = Some(*state),
            RuleEffect::Pin(on) => resolved.pin = Some(*on),
            RuleEffect::NoAnim(on) => resolved.no_anim = Some(*on),
            RuleEffect::DimAround(on) => resolved.dim_around = Some(*on),
            RuleEffect::IdleInhibit(mode) => resolved.idle_inhibit = Some(*mode),
            RuleEffect::Size(size) => resolved.size = Some(size.clone()),
            RuleEffect::MinSize(size) => resolved.min_size = Some(size.clone()),
            RuleEffect::MaxSize(size) => resolved.max_size = Some(size.clone()),
            RuleEffect::Move(position) => resolved.position = Some(position.clone()),
            RuleEffect::Center(on) => resolved.center = Some(*on),
            RuleEffect::Workspace(workspace) => resolved.workspace = Some(workspace.clone()),
            RuleEffect::Monitor(monitor) => resolved.monitor = Some(monitor.clone()),
            RuleEffect::Tag(tag) => resolved.tags.push(tag.clone()),
            RuleEffect::Opacity(opacity) => resolved.opacity = Some(*opacity),
            RuleEffect::BorderColor(color) => resolved.border_color = Some(color.clone()),
            RuleEffect::Rounding(rounding) => resolved.rounding = Some(*rounding),
            RuleEffect::BorderSize(px) => resolved.border_size = Some(*px),
            RuleEffect::NoShadow(on) => resolved.shadow_enabled = Some(!on),
        }
    }
    resolved
}

impl ResolvedEffects {

    #[must_use]
    pub fn window_style(&self) -> crate::settings::WindowStyle {
        let mut style = crate::settings::WindowStyle::default();
        style.floating = self.floating;
        style.border_width = self.border_size;
        style.shadow_enabled = self.shadow_enabled;
        style.opacity = self.opacity.map(|opacity| opacity.active);
        if let Some(rounding) = &self.rounding {
            style.border_radius = Some(rounding.corners[0]);
        }
        if let Some(color) = &self.border_color {
            if color.active.len() == 1 {
                style.border_color = Some(color.active[0]);
            } else if !color.active.is_empty() {
                style.border_gradient = Some(color.active.clone());
            }
            if !color.inactive.is_empty() {
                style.border_gradient_unfocused = Some(color.inactive.clone());
            }
            style.border_angle = color.active_angle_deg.map(|deg| deg as f32);
        }
        style
    }
}

pub mod layout_semantics {

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct IRect {

        pub x: i32,

        pub y: i32,

        pub w: i32,

        pub h: i32,
    }

    impl IRect {

        #[must_use]
        pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
            Self { x, y, w, h }
        }

        #[must_use]
        pub const fn right(&self) -> i32 {
            self.x.saturating_add(self.w)
        }

        #[must_use]
        pub const fn bottom(&self) -> i32 {
            self.y.saturating_add(self.h)
        }

        #[must_use]
        pub fn area(&self) -> i64 {
            i64::from(self.w.max(0)) * i64::from(self.h.max(0))
        }

        #[must_use]
        pub const fn overlaps(&self, other: &Self) -> bool {
            self.x < other.right()
                && other.x < self.right()
                && self.y < other.bottom()
                && other.y < self.bottom()
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct LayoutGaps {

        pub outer_x: i32,

        pub outer_y: i32,

        pub inner_x: i32,

        pub inner_y: i32,
    }

    impl LayoutGaps {

        #[must_use]
        pub fn apply_outer(&self, area: IRect) -> IRect {
            let ox = self.outer_x.max(0).min(area.w.max(0) / 2);
            let oy = self.outer_y.max(0).min(area.h.max(0) / 2);
            IRect {
                x: area.x.saturating_add(ox),
                y: area.y.saturating_add(oy),
                w: (area.w.max(0) - 2 * ox).max(0),
                h: (area.h.max(0) - 2 * oy).max(0),
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SplitAxis {

        SideBySide,

        TopBottom,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DwindleOptions {

        pub split_ratio: f32,

        pub split_width_multiplier: f32,

        pub preserve_split: bool,

        pub smart_split: bool,

        pub force_axis: Option<SplitAxis>,
    }

    impl Default for DwindleOptions {
        fn default() -> Self {
            Self {
                split_ratio: 1.0,
                split_width_multiplier: 1.0,
                preserve_split: false,
                smart_split: false,
                force_axis: None,
            }
        }
    }

    #[must_use]
    pub fn dwindle_fraction(opts: &DwindleOptions) -> f32 {
        let ratio = if opts.split_ratio.is_finite() {
            opts.split_ratio.clamp(0.1, 1.9)
        } else {
            1.0
        };
        ratio / 2.0
    }

    #[must_use]
    pub fn dwindle_axis(
        area: IRect,
        opts: &DwindleOptions,
        previous: Option<SplitAxis>,
    ) -> SplitAxis {
        if let Some(axis) = opts.force_axis {
            return axis;
        }
        if opts.preserve_split {
            if let Some(axis) = previous {
                return axis;
            }
        }
        let multiplier = if opts.split_width_multiplier.is_finite() {
            f64::from(opts.split_width_multiplier.clamp(0.1, 3.0))
        } else {
            1.0
        };
        if f64::from(area.h.max(0)) * multiplier > f64::from(area.w.max(0)) {
            SplitAxis::TopBottom
        } else {
            SplitAxis::SideBySide
        }
    }

    #[must_use]
    pub fn smart_split(area: IRect, cursor: (i32, i32)) -> (SplitAxis, bool) {
        let w = area.w.max(0);
        let h = area.h.max(0);
        let dx = i64::from(cursor.0) - i64::from(area.x) - i64::from(w) / 2;
        let dy = i64::from(cursor.1) - i64::from(area.y) - i64::from(h) / 2;
        if dx == 0 && dy == 0 {
            let axis = if h > w {
                SplitAxis::TopBottom
            } else {
                SplitAxis::SideBySide
            };
            return (axis, false);
        }

        let horizontal = if dx == 0 {
            false
        } else {
            let slope = dy.abs() as f64 / dx.abs() as f64;
            let proportions = if w == 0 {
                f64::INFINITY
            } else {
                h as f64 / w as f64
            };
            slope < proportions
        };
        if horizontal {
            (SplitAxis::SideBySide, dx < 0)
        } else {
            (SplitAxis::TopBottom, dy < 0)
        }
    }

    fn split_len(len: i32, gap: i32, fraction: f64) -> (i32, i32, i32) {
        let len = len.max(0);
        let gap_used = gap.max(0).min(len);
        let usable = len - gap_used;
        let fraction = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let first = (f64::from(usable) * fraction).round() as i32;
        let first = first.clamp(0, usable);
        (first, gap_used, usable - first)
    }

    fn split_region(
        area: IRect,
        axis: SplitAxis,
        fraction: f64,
        gaps: &LayoutGaps,
    ) -> (IRect, IRect) {
        match axis {
            SplitAxis::SideBySide => {
                let (first, gap, second) = split_len(area.w, gaps.inner_x, fraction);
                (
                    IRect::new(area.x, area.y, first, area.h),
                    IRect::new(area.x.saturating_add(first + gap), area.y, second, area.h),
                )
            }
            SplitAxis::TopBottom => {
                let (first, gap, second) = split_len(area.h, gaps.inner_y, fraction);
                (
                    IRect::new(area.x, area.y, area.w, first),
                    IRect::new(area.x, area.y.saturating_add(first + gap), area.w, second),
                )
            }
        }
    }

    #[must_use]
    pub fn dwindle_rects_with_axes(
        area: IRect,
        count: usize,
        opts: &DwindleOptions,
        gaps: &LayoutGaps,
        cursors: &[(i32, i32)],
        previous: &[SplitAxis],
    ) -> (Vec<IRect>, Vec<SplitAxis>) {
        let area = gaps.apply_outer(area);
        if count == 0 {
            return (Vec::new(), Vec::new());
        }
        let mut rects = vec![area; count];
        let mut axes = Vec::with_capacity(count - 1);
        let fraction = f64::from(dwindle_fraction(opts));
        for new_index in 1..count {
            let existing = new_index - 1;
            let region = rects[existing];
            let (chosen_axis, new_first) = if opts.smart_split {
                cursors
                    .get(existing)
                    .map(|&cursor| smart_split(region, cursor))
                    .unwrap_or_else(|| {
                        (
                            dwindle_axis(region, opts, previous.get(existing).copied()),
                            false,
                        )
                    })
            } else {
                (
                    dwindle_axis(region, opts, previous.get(existing).copied()),
                    false,
                )
            };
            let (first, second) = split_region(region, chosen_axis, fraction, gaps);
            if new_first {
                rects[new_index] = first;
                rects[existing] = second;
            } else {
                rects[existing] = first;
                rects[new_index] = second;
            }
            axes.push(chosen_axis);
        }
        (rects, axes)
    }

    #[must_use]
    pub fn dwindle_rects(
        area: IRect,
        count: usize,
        opts: &DwindleOptions,
        gaps: &LayoutGaps,
        cursors: &[(i32, i32)],
    ) -> Vec<IRect> {
        dwindle_rects_with_axes(area, count, opts, gaps, cursors, &[]).0
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct MasterOptions {

        pub mfact: f32,

        pub master_count: usize,

        pub new_is_master: bool,

        pub vertical: bool,
    }

    impl Default for MasterOptions {
        fn default() -> Self {
            Self {
                mfact: 0.55,
                master_count: 1,
                new_is_master: false,
                vertical: false,
            }
        }
    }

    #[must_use]
    pub fn master_order(count: usize, new_is_master: bool) -> Vec<usize> {
        let mut order: Vec<usize> = (0..count).collect();
        if new_is_master && count > 1 {
            order.rotate_right(1);
        }
        order
    }

    fn linear_slices(total: i32, count: usize, gap: i32) -> Vec<(i32, i32)> {
        if count == 0 {
            return Vec::new();
        }
        let total = total.max(0);
        if count == 1 {
            return vec![(0, total)];
        }
        let gap_used = gap.max(0).min(total / (count as i32 - 1));
        let usable = (total - gap_used * (count as i32 - 1)).max(0);
        let base = usable / count as i32;
        let remainder = usable % count as i32;
        let mut slices = Vec::with_capacity(count);
        let mut offset = 0;
        for index in 0..count {
            let len = base + if (index as i32) < remainder { 1 } else { 0 };
            slices.push((offset, len));
            offset += len;
            if index + 1 < count {
                offset += gap_used;
            }
        }
        slices
    }

    #[must_use]
    pub fn master_rects(
        area: IRect,
        count: usize,
        opts: &MasterOptions,
        gaps: &LayoutGaps,
    ) -> Vec<IRect> {
        if count == 0 {
            return Vec::new();
        }
        let area = gaps.apply_outer(area);
        let mfact = if opts.mfact.is_finite() {
            f64::from(opts.mfact.clamp(0.05, 0.95))
        } else {
            0.55
        };
        let order = master_order(count, opts.new_is_master);
        let masters = opts.master_count.min(count);
        let mut tiling = vec![IRect::default(); count];

        let fill = |rects: &mut [IRect], positions: std::ops::Range<usize>, region: IRect| {
            let n = positions.len();
            if n == 0 {
                return;
            }
            if opts.vertical {
                let slices = linear_slices(region.w, n, gaps.inner_x);
                for (pos, (offset, len)) in positions.zip(slices) {
                    rects[pos] =
                        IRect::new(region.x.saturating_add(offset), region.y, len, region.h);
                }
            } else {
                let slices = linear_slices(region.h, n, gaps.inner_y);
                for (pos, (offset, len)) in positions.zip(slices) {
                    rects[pos] =
                        IRect::new(region.x, region.y.saturating_add(offset), region.w, len);
                }
            }
        };

        if masters == 0 {
            fill(&mut tiling, 0..count, area);
        } else if masters == count {
            fill(&mut tiling, 0..count, area);
        } else if opts.vertical {
            let (master_len, gap, stack_len) = split_len(area.h, gaps.inner_y, mfact);
            let master_region = IRect::new(area.x, area.y, area.w, master_len);
            let stack_region = IRect::new(
                area.x,
                area.y.saturating_add(master_len + gap),
                area.w,
                stack_len,
            );
            fill(&mut tiling, 0..masters, master_region);
            fill(&mut tiling, masters..count, stack_region);
        } else {
            let (master_len, gap, stack_len) = split_len(area.w, gaps.inner_x, mfact);
            let master_region = IRect::new(area.x, area.y, master_len, area.h);
            let stack_region = IRect::new(
                area.x.saturating_add(master_len + gap),
                area.y,
                stack_len,
                area.h,
            );
            fill(&mut tiling, 0..masters, master_region);
            fill(&mut tiling, masters..count, stack_region);
        }

        let mut rects = vec![IRect::default(); count];
        for (position, &window) in order.iter().enumerate() {
            rects[window] = tiling[position];
        }
        rects
    }
}

#[cfg(test)]
mod tests {
    use super::layout_semantics::*;
    use super::*;

    #[test]
    fn parses_bare_and_valued_booleans() {
        assert_eq!(parse_effect("float").unwrap(), RuleEffect::Float);
        assert_eq!(parse_effect("float 1").unwrap(), RuleEffect::Float);
        assert_eq!(parse_effect("float true").unwrap(), RuleEffect::Float);
        assert_eq!(parse_effect("float 0").unwrap(), RuleEffect::Tile);
        assert_eq!(parse_effect("tile 0").unwrap(), RuleEffect::Float);
        assert_eq!(
            parse_effect("fullscreen").unwrap(),
            RuleEffect::Fullscreen(true)
        );
        assert_eq!(
            parse_effect("fullscreen off").unwrap(),
            RuleEffect::Fullscreen(false)
        );
        assert_eq!(
            parse_effect("maximize yes").unwrap(),
            RuleEffect::Maximize(true)
        );
        assert_eq!(parse_effect("pin").unwrap(), RuleEffect::Pin(true));
        assert_eq!(parse_effect("noanim").unwrap(), RuleEffect::NoAnim(true));
        assert_eq!(
            parse_effect("no_anim 0").unwrap(),
            RuleEffect::NoAnim(false)
        );
        assert_eq!(
            parse_effect("dimaround").unwrap(),
            RuleEffect::DimAround(true)
        );
        assert_eq!(
            parse_effect("dim_around").unwrap(),
            RuleEffect::DimAround(true)
        );
        assert_eq!(
            parse_effect("noshadow").unwrap(),
            RuleEffect::NoShadow(true)
        );
        assert_eq!(parse_effect(" FLOAT ").unwrap(), RuleEffect::Float);
    }

    #[test]
    fn rejects_bad_booleans_and_unknown_effects() {
        assert!(parse_effect("").is_err());
        assert!(parse_effect("float maybe").is_err());
        assert!(parse_effect("float 1 0").is_err());
        assert!(parse_effect("frobnicate").is_err());
        assert!(parse_effect("float!").is_err());
    }

    #[test]
    fn parses_size_move_and_limits() {
        assert_eq!(
            parse_effect("size 800 600").unwrap(),
            RuleEffect::Size(Vec2Dim {
                x: Dim::Px(800),
                y: Dim::Px(600)
            })
        );
        assert_eq!(
            parse_effect("sizewindow 50% 25%").unwrap(),
            RuleEffect::Size(Vec2Dim {
                x: Dim::Percent(50.0),
                y: Dim::Percent(25.0)
            })
        );
        assert_eq!(
            parse_effect("pos 100 -20").unwrap(),
            RuleEffect::Move(Vec2Dim {
                x: Dim::Px(100),
                y: Dim::Px(-20)
            })
        );
        assert_eq!(
            parse_effect("move monitor_w*0.5 10").unwrap(),
            RuleEffect::Move(Vec2Dim {
                x: Dim::Expr("monitor_w*0.5".to_owned()),
                y: Dim::Px(10),
            })
        );
        assert_eq!(
            parse_effect("maxsize 1920 1080").unwrap(),
            RuleEffect::MaxSize(Vec2Dim {
                x: Dim::Px(1920),
                y: Dim::Px(1080)
            })
        );
        assert_eq!(
            parse_effect("min_size 320 240").unwrap(),
            RuleEffect::MinSize(Vec2Dim {
                x: Dim::Px(320),
                y: Dim::Px(240)
            })
        );
    }

    #[test]
    fn rejects_malformed_dimensions() {
        assert!(parse_effect("size").is_err());
        assert!(parse_effect("size 800").is_err());
        assert!(parse_effect("size 800 600 700").is_err());
        assert!(parse_effect("size -5 600").is_err());
        assert!(parse_effect("size 150% 600").is_err());
        assert!(parse_effect("size abc% 600").is_err());
        assert!(parse_effect("size 800,600 100").is_err());
        assert!(parse_effect("move 99999999999999999999 0").is_err());
    }

    #[test]
    fn dimensions_resolve_percent_and_pixels() {
        assert_eq!(Dim::Px(42).resolve(1000), Some(42));
        assert_eq!(Dim::Percent(50.0).resolve(1000), Some(500));
        assert_eq!(Dim::Percent(33.3).resolve(1000), Some(333));
        assert_eq!(Dim::Expr("monitor_w/2".to_owned()).resolve(1000), None);
    }

    #[test]
    fn parses_workspace_forms() {
        assert_eq!(
            parse_effect("workspace 3").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Id(3))
        );
        assert_eq!(
            parse_effect("workspace name:web").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Name("web".to_owned()))
        );
        assert_eq!(
            parse_effect("workspace special:scratch").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Special("scratch".to_owned()))
        );
        assert_eq!(
            parse_effect("workspace special").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Special(String::new()))
        );
        assert!(parse_effect("workspace 0").is_err());
        assert!(parse_effect("workspace +1").is_err());
        assert!(parse_effect("workspace -1").is_err());
        assert!(parse_effect("workspace").is_err());
        assert!(parse_effect("workspace 1 2").is_err());
    }

    #[test]
    fn parses_tag_idle_and_fullscreen_state() {
        assert_eq!(
            parse_effect("tag web").unwrap(),
            RuleEffect::Tag("web".to_owned())
        );
        assert_eq!(
            parse_effect("tag +web").unwrap(),
            RuleEffect::Tag("+web".to_owned())
        );
        assert_eq!(
            parse_effect("tag -web*").unwrap(),
            RuleEffect::Tag("-web*".to_owned())
        );
        assert!(parse_effect("tag").is_err());
        assert!(parse_effect("tag a b").is_err());

        assert_eq!(
            parse_effect("idleinhibit focus").unwrap(),
            RuleEffect::IdleInhibit(IdleInhibitMode::Focus)
        );
        assert_eq!(
            parse_effect("idle_inhibit always").unwrap(),
            RuleEffect::IdleInhibit(IdleInhibitMode::Always)
        );
        assert_eq!(
            parse_effect("idleinhibit none").unwrap(),
            RuleEffect::IdleInhibit(IdleInhibitMode::None)
        );
        assert!(parse_effect("idleinhibit").is_err());
        assert!(parse_effect("idleinhibit sometimes").is_err());

        assert_eq!(
            parse_effect("fullscreenstate 1").unwrap(),
            RuleEffect::FullscreenState(FullscreenState {
                internal: 1,
                client: None
            })
        );
        assert_eq!(
            parse_effect("fullscreen_state 0 2").unwrap(),
            RuleEffect::FullscreenState(FullscreenState {
                internal: 0,
                client: Some(2)
            })
        );
        assert!(parse_effect("fullscreen_state x").is_err());
        assert!(parse_effect("fullscreen_state 1 2 3").is_err());
    }

    #[test]
    fn parses_opacity_forms() {
        assert_eq!(
            parse_effect("opacity 0.8").unwrap(),
            RuleEffect::Opacity(OpacityRule {
                active: 0.8,
                inactive: 0.8,
                fullscreen: 0.8,
                overridden: [false; 3],
            })
        );
        assert_eq!(
            parse_effect("opacity 0.8 override").unwrap(),
            RuleEffect::Opacity(OpacityRule {
                active: 0.8,
                inactive: 0.8,
                fullscreen: 0.8,
                overridden: [true; 3],
            })
        );
        let three = parse_effect("opacity 0.9 0.7 0.5").unwrap();
        assert_eq!(
            three,
            RuleEffect::Opacity(OpacityRule {
                active: 0.9,
                inactive: 0.7,
                fullscreen: 0.5,
                overridden: [false; 3],
            })
        );
        assert!(parse_effect("opacity").is_err());
        assert!(parse_effect("opacity 1.5").is_err());
        assert!(parse_effect("opacity -0.1").is_err());
        assert!(parse_effect("opacity 0.1 0.2 0.3 0.4").is_err());
        assert!(parse_effect("opacity override 0.8").is_err());
        assert!(parse_effect("opacity high").is_err());
    }

    #[test]
    fn parses_border_colors() {
        let one = parse_effect("bordercolor #ff0000").unwrap();
        assert_eq!(
            one,
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0]],
                inactive: vec![],
                active_angle_deg: None,
                inactive_angle_deg: None,
            })
        );
        let two = parse_effect("border_color #ff0000 #00ff00").unwrap();
        assert_eq!(
            two,
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0]],
                inactive: vec![[0.0, 1.0, 0.0]],
                active_angle_deg: None,
                inactive_angle_deg: None,
            })
        );
        let gradient = parse_effect("bordercolor #ff0000 #0000ff 45deg #00ff00").unwrap();
        assert_eq!(
            gradient,
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
                inactive: vec![[0.0, 1.0, 0.0]],
                active_angle_deg: Some(45),
                inactive_angle_deg: None,
            })
        );
        assert_eq!(
            parse_effect("bordercolor rgb(255,128,0)").unwrap(),
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 128.0 / 255.0, 0.0]],
                ..BorderColorRule::default()
            })
        );
        assert_eq!(
            parse_effect("bordercolor 0xffff0000").unwrap(),
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0]],
                ..BorderColorRule::default()
            })
        );
        assert!(parse_effect("bordercolor").is_err());
        assert!(parse_effect("bordercolor red").is_err());
        assert!(parse_effect("bordercolor #ff00").is_err());
        assert!(parse_effect("bordercolor whole_monitor").is_err());
        assert!(parse_effect("bordercolor #ff0000 xdeg").is_err());
    }

    #[test]
    fn parses_rounding_forms() {
        assert_eq!(
            parse_effect("rounding 12").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [12; 4],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding! 12").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [12; 4],
                force: true
            })
        );
        assert_eq!(
            parse_effect("rounding 1 2").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [1, 2, 1, 2],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding 1 2 3").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [1, 2, 3, 2],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding 1 2 3 4").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [1, 2, 3, 4],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding +5").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [5; 4],
                force: false
            })
        );
        assert!(parse_effect("rounding").is_err());
        assert!(parse_effect("rounding -1").is_err());
        assert!(parse_effect("rounding 101").is_err());
        assert!(parse_effect("rounding 1 2 3 4 5").is_err());
        assert!(parse_effect("rounding big").is_err());
    }

    #[test]
    fn parses_border_size() {
        assert_eq!(
            parse_effect("border_size 3").unwrap(),
            RuleEffect::BorderSize(3)
        );
        assert_eq!(
            parse_effect("bordersize 0").unwrap(),
            RuleEffect::BorderSize(0)
        );
        assert!(parse_effect("border_size").is_err());
        assert!(parse_effect("border_size -1").is_err());
    }

    #[test]
    fn matcher_is_full_match_and_case_sensitive() {
        let firefox = Pattern::new("firefox").unwrap();
        assert!(firefox.matches("firefox"));
        assert!(!firefox.matches("firefox-esr"));
        assert!(!firefox.matches("Firefox"));
        let star = Pattern::new("*fire*").unwrap();
        assert!(star.matches("firefox-esr"));
        let question = Pattern::new("f?refox").unwrap();
        assert!(question.matches("firefox"));
        assert!(!question.matches("frefx"));
        let anchored = Pattern::new("^firefox$").unwrap();
        assert!(anchored.matches("firefox"));
        let dotstar = Pattern::new("fire.*").unwrap();
        assert!(dotstar.matches("firefox"));
        let escaped = Pattern::new(r"foo\.bar").unwrap();
        assert!(escaped.matches("foo.bar"));
        assert!(!escaped.matches("fooXbar"));
    }

    #[test]
    fn matcher_supports_negative_prefix() {
        let pattern = Pattern::new("negative:*test*").unwrap();
        assert!(pattern.is_negative());
        assert!(pattern.matches("firefox"));
        assert!(!pattern.matches("test-window"));
    }

    #[test]
    fn matcher_rejects_regex_constructs() {
        assert!(Pattern::new("(firefox|chromium)").is_err());
        assert!(Pattern::new("[a-z]+").is_err());
        assert!(Pattern::new("firefox+").is_err());
        assert!(Pattern::new("a{2,3}").is_err());
        assert!(Pattern::new("foo\\").is_err());
    }

    #[test]
    fn matcher_requires_both_class_and_title() {
        let both = RuleMatcher::new(Some("firefox"), Some("*Picture*")).unwrap();
        assert!(both.matches("firefox", "Picture-in-Picture"));
        assert!(!both.matches("firefox", "Mozilla"));
        assert!(!both.matches("chromium", "Picture-in-Picture"));

        let class_only = RuleMatcher::new(Some("firefox"), None).unwrap();
        assert!(class_only.matches("firefox", "anything"));

        let empty = RuleMatcher::default();
        assert!(empty.matches("anything", "at all"));
    }

    #[test]
    fn empty_rule_list_resolves_to_nothing() {
        let effects = apply_rules(&[], "firefox", "Mozilla");
        assert!(effects.is_empty());
        let resolved = resolve(&effects);
        assert_eq!(resolved, ResolvedEffects::default());
    }

    #[test]
    fn apply_rules_accumulates_in_order_and_skips_disabled() {
        let mut disabled = WindowRule::new(
            RuleMatcher::new(Some("firefox"), None).unwrap(),
            vec![RuleEffect::Tile],
        );
        disabled.enabled = false;
        let rules = vec![
            WindowRule::new(
                RuleMatcher::new(Some("firefox"), None).unwrap(),
                vec![RuleEffect::Float],
            ),
            WindowRule::new(
                RuleMatcher::new(Some("*"), Some("*Picture*")).unwrap(),
                vec![RuleEffect::Fullscreen(true)],
            ),
            disabled,
            WindowRule::new(
                RuleMatcher::new(Some("chromium"), None).unwrap(),
                vec![RuleEffect::Pin(true)],
            ),
        ];
        assert_eq!(
            apply_rules(&rules, "firefox", "Picture-in-Picture"),
            vec![RuleEffect::Float, RuleEffect::Fullscreen(true)]
        );
        assert_eq!(
            apply_rules(&rules, "firefox", "Mozilla"),
            vec![RuleEffect::Float]
        );
    }

    #[test]
    fn resolve_is_last_wins_per_kind() {
        let effects = vec![
            RuleEffect::Float,
            RuleEffect::Fullscreen(true),
            RuleEffect::Maximize(true),
            RuleEffect::Tile,
            RuleEffect::Fullscreen(false),
            parse_effect("size 100 100").unwrap(),
            parse_effect("size 200 200").unwrap(),
            RuleEffect::Tag("a".to_owned()),
            RuleEffect::Tag("b".to_owned()),
            RuleEffect::NoShadow(true),
            RuleEffect::NoShadow(false),
        ];
        let resolved = resolve(&effects);
        assert_eq!(resolved.floating, Some(false));
        assert_eq!(resolved.fullscreen, Some(false));
        assert_eq!(resolved.maximize, Some(true));
        assert_eq!(
            resolved.size,
            Some(Vec2Dim {
                x: Dim::Px(200),
                y: Dim::Px(200)
            })
        );

        assert_eq!(resolved.tags, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(resolved.shadow_enabled, Some(true));
    }

    #[test]
    fn resolve_collects_unsupported_effects() {
        let resolved = resolve(&[
            RuleEffect::Pin(true),
            RuleEffect::DimAround(true),
            RuleEffect::Float,
        ]);
        assert_eq!(
            resolved.unsupported,
            vec![RuleEffect::Pin(true), RuleEffect::DimAround(true)]
        );
        assert!(RuleEffect::Float.supported());
        assert!(!RuleEffect::Tag("x".to_owned()).supported());
        assert!(
            !RuleEffect::MinSize(Vec2Dim {
                x: Dim::Px(1),
                y: Dim::Px(1)
            })
            .supported()
        );
    }

    #[test]
    fn resolved_mirrors_window_style_fields() {
        let resolved = resolve(&[
            RuleEffect::Float,
            RuleEffect::BorderSize(3),
            parse_effect("rounding 8").unwrap(),
            parse_effect("opacity 0.8").unwrap(),
            parse_effect("bordercolor #ff0000 #00ff00").unwrap(),
            RuleEffect::NoShadow(true),
        ]);
        let style = resolved.window_style();
        assert_eq!(style.floating, Some(true));
        assert_eq!(style.border_width, Some(3));
        assert_eq!(style.border_radius, Some(8));
        assert_eq!(style.opacity, Some(0.8));
        assert_eq!(style.border_color, Some([1.0, 0.0, 0.0]));
        assert_eq!(style.border_gradient_unfocused, Some(vec![[0.0, 1.0, 0.0]]));
        assert_eq!(style.shadow_enabled, Some(false));

        assert_eq!(style.game_mode, None);
        assert_eq!(style.titlebar, None);
    }

    fn assert_non_overlapping_inside(rects: &[IRect], area: IRect) {
        for (i, a) in rects.iter().enumerate() {
            assert!(
                a.x >= area.x && a.y >= area.y,
                "rect {i} escapes area: {a:?}"
            );
            assert!(
                a.right() <= area.right() && a.bottom() <= area.bottom(),
                "rect {i} escapes area: {a:?}"
            );
            for b in rects.iter().skip(i + 1) {
                assert!(!a.overlaps(b), "rects overlap: {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn dwindle_one_window_fills_gapped_area() {
        let gaps = LayoutGaps {
            outer_x: 10,
            outer_y: 10,
            inner_x: 4,
            inner_y: 4,
        };
        let rects = dwindle_rects(
            IRect::new(0, 0, 100, 80),
            1,
            &DwindleOptions::default(),
            &gaps,
            &[],
        );
        assert_eq!(rects, vec![IRect::new(10, 10, 80, 60)]);
        assert!(
            dwindle_rects(
                IRect::new(0, 0, 100, 80),
                0,
                &DwindleOptions::default(),
                &gaps,
                &[]
            )
            .is_empty()
        );
    }

    #[test]
    fn dwindle_two_windows_split_by_ratio() {
        let area = IRect::new(0, 0, 100, 80);
        let gaps = LayoutGaps::default();

        let rects = dwindle_rects(area, 2, &DwindleOptions::default(), &gaps, &[]);
        assert_eq!(rects[0], IRect::new(0, 0, 50, 80));
        assert_eq!(rects[1], IRect::new(50, 0, 50, 80));

        let opts = DwindleOptions {
            split_ratio: 1.9,
            ..DwindleOptions::default()
        };
        let rects = dwindle_rects(area, 2, &opts, &gaps, &[]);
        assert_eq!(rects[0].w, 95);
        assert_eq!(rects[1], IRect::new(95, 0, 5, 80));

        let tall = IRect::new(0, 0, 40, 100);
        let rects = dwindle_rects(tall, 2, &DwindleOptions::default(), &gaps, &[]);
        assert_eq!(rects[0], IRect::new(0, 0, 40, 50));
        assert_eq!(rects[1], IRect::new(0, 50, 40, 50));
    }

    #[test]
    fn dwindle_three_and_four_windows_tile_without_overlap() {
        let area = IRect::new(0, 0, 100, 80);
        let gaps = LayoutGaps {
            outer_x: 0,
            outer_y: 0,
            inner_x: 4,
            inner_y: 4,
        };
        let opts = DwindleOptions::default();

        let three = dwindle_rects(area, 3, &opts, &gaps, &[]);
        assert_non_overlapping_inside(&three, area);

        assert_eq!(three[0], IRect::new(0, 0, 48, 80));
        assert_eq!(three[1], IRect::new(52, 0, 48, 38));
        assert_eq!(three[2], IRect::new(52, 42, 48, 38));

        assert_eq!(three.iter().map(IRect::area).sum::<i64>(), 7488);

        let four = dwindle_rects(area, 4, &opts, &gaps, &[]);
        assert_non_overlapping_inside(&four, area);

        assert_eq!(four[2], IRect::new(52, 42, 22, 38));
        assert_eq!(four[3], IRect::new(78, 42, 22, 38));

        assert_eq!(four.iter().map(IRect::area).sum::<i64>(), 7336);
    }

    #[test]
    fn dwindle_preserve_split_keeps_previous_axis() {

        let area = IRect::new(0, 0, 100, 100);
        let gaps = LayoutGaps::default();
        let square = IRect::new(0, 0, 100, 100);
        assert_eq!(
            dwindle_axis(square, &DwindleOptions::default(), None),
            SplitAxis::SideBySide
        );
        let right_half = IRect::new(50, 0, 50, 100);
        assert_eq!(
            dwindle_axis(right_half, &DwindleOptions::default(), None),
            SplitAxis::TopBottom
        );

        let preserve = DwindleOptions {
            preserve_split: true,
            ..DwindleOptions::default()
        };
        assert_eq!(
            dwindle_axis(right_half, &preserve, Some(SplitAxis::SideBySide)),
            SplitAxis::SideBySide
        );

        let (rects, axes) = dwindle_rects_with_axes(
            area,
            3,
            &preserve,
            &gaps,
            &[],
            &[SplitAxis::SideBySide, SplitAxis::SideBySide],
        );
        assert_eq!(axes, vec![SplitAxis::SideBySide, SplitAxis::SideBySide]);
        assert_eq!(rects[1], IRect::new(50, 0, 25, 100));
        assert_eq!(rects[2], IRect::new(75, 0, 25, 100));
        assert_non_overlapping_inside(&rects, area);

        let (rects, axes) =
            dwindle_rects_with_axes(area, 3, &DwindleOptions::default(), &gaps, &[], &[]);
        assert_eq!(axes, vec![SplitAxis::SideBySide, SplitAxis::TopBottom]);
        assert_eq!(rects[1], IRect::new(50, 0, 50, 50));
    }

    #[test]
    fn smart_split_picks_axis_and_side_from_cursor() {
        let area = IRect::new(0, 0, 100, 100);

        assert_eq!(smart_split(area, (90, 55)), (SplitAxis::SideBySide, false));

        assert_eq!(smart_split(area, (10, 55)), (SplitAxis::SideBySide, true));

        assert_eq!(smart_split(area, (55, 90)), (SplitAxis::TopBottom, false));

        assert_eq!(smart_split(area, (55, 10)), (SplitAxis::TopBottom, true));

        assert_eq!(smart_split(area, (50, 50)), (SplitAxis::SideBySide, false));
    }

    #[test]
    fn smart_split_rects_place_new_window_on_cursor_side() {
        let area = IRect::new(0, 0, 100, 80);
        let opts = DwindleOptions {
            smart_split: true,
            ..DwindleOptions::default()
        };

        let rects = dwindle_rects(area, 2, &opts, &LayoutGaps::default(), &[(10, 40)]);
        assert_eq!(rects[0], IRect::new(50, 0, 50, 80));
        assert_eq!(rects[1], IRect::new(0, 0, 50, 80));
    }

    #[test]
    fn dwindle_force_axis_overrides_aspect() {
        let opts = DwindleOptions {
            force_axis: Some(SplitAxis::TopBottom),
            ..DwindleOptions::default()
        };
        let rects = dwindle_rects(
            IRect::new(0, 0, 100, 80),
            2,
            &opts,
            &LayoutGaps::default(),
            &[],
        );
        assert_eq!(rects[0], IRect::new(0, 0, 100, 40));
        assert_eq!(rects[1], IRect::new(0, 40, 100, 40));
    }

    #[test]
    fn master_first_window_gets_mfact_of_width() {
        let area = IRect::new(0, 0, 1000, 600);
        let opts = MasterOptions {
            mfact: 0.6,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 3, &opts, &LayoutGaps::default());
        assert_eq!(rects[0], IRect::new(0, 0, 600, 600));
        assert_eq!(rects[1], IRect::new(600, 0, 400, 300));
        assert_eq!(rects[2], IRect::new(600, 300, 400, 300));
    }

    #[test]
    fn master_new_is_master_demotes_old_master_in_place() {
        assert_eq!(master_order(3, false), vec![0, 1, 2]);
        assert_eq!(master_order(3, true), vec![2, 0, 1]);
        assert_eq!(master_order(0, true), Vec::<usize>::new());
        assert_eq!(master_order(1, true), vec![0]);

        let area = IRect::new(0, 0, 1000, 600);
        let opts = MasterOptions {
            mfact: 0.6,
            new_is_master: true,
            ..MasterOptions::default()
        };

        let rects = master_rects(area, 3, &opts, &LayoutGaps::default());
        assert_eq!(rects[2], IRect::new(0, 0, 600, 600));
        assert_eq!(rects[0], IRect::new(600, 0, 400, 300));
        assert_eq!(rects[1], IRect::new(600, 300, 400, 300));
    }

    #[test]
    fn master_clamps_mfact_and_handles_edges() {
        let area = IRect::new(0, 0, 1000, 600);
        let opts = MasterOptions {
            mfact: 0.99,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 2, &opts, &LayoutGaps::default());
        assert_eq!(rects[0].w, 950);

        let opts = MasterOptions {
            master_count: 0,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 2, &opts, &LayoutGaps::default());
        assert_eq!(rects[0], IRect::new(0, 0, 1000, 300));
        assert_eq!(rects[1], IRect::new(0, 300, 1000, 300));

        let opts = MasterOptions {
            master_count: 5,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 2, &opts, &LayoutGaps::default());
        assert_eq!(rects[0], IRect::new(0, 0, 1000, 300));
        assert_eq!(rects[1], IRect::new(0, 300, 1000, 300));

        assert!(
            master_rects(area, 0, &MasterOptions::default(), &LayoutGaps::default()).is_empty()
        );
        let single = master_rects(area, 1, &MasterOptions::default(), &LayoutGaps::default());
        assert_eq!(single, vec![area]);
    }

    #[test]
    fn master_vertical_and_gaps() {
        let area = IRect::new(0, 0, 800, 600);
        let gaps = LayoutGaps {
            outer_x: 0,
            outer_y: 0,
            inner_x: 0,
            inner_y: 10,
        };
        let opts = MasterOptions {
            mfact: 0.5,
            vertical: true,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 3, &opts, &gaps);

        assert_eq!(rects[0], IRect::new(0, 0, 800, 295));
        assert_eq!(rects[1], IRect::new(0, 305, 400, 295));
        assert_eq!(rects[2], IRect::new(400, 305, 400, 295));
    }
}
