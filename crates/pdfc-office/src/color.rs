//! Color parsing, theme scheme resolution, and OOXML color transforms.
use crate::xml::Node;
use std::collections::BTreeMap;

pub(crate) type Rgb = [f64; 3];

pub(crate) const BLACK: Rgb = [0.0, 0.0, 0.0];
pub(crate) const WHITE: Rgb = [1.0, 1.0, 1.0];

/// Theme color palette (`a:clrScheme`) plus optional slide-master color map (`p:clrMap`).
#[derive(Clone, Debug)]
pub(crate) struct ThemeColors {
    pub scheme: BTreeMap<String, Rgb>,
    pub map: BTreeMap<String, String>,
    pub major_font: Option<String>,
    pub minor_font: Option<String>,
}

impl Default for ThemeColors {
    fn default() -> Self {
        let mut scheme = BTreeMap::new();
        for (name, hex) in [
            ("dk1", "000000"),
            ("lt1", "FFFFFF"),
            ("dk2", "1F497D"),
            ("lt2", "EEECE1"),
            ("accent1", "4472C4"),
            ("accent2", "ED7D31"),
            ("accent3", "A5A5A5"),
            ("accent4", "FFC000"),
            ("accent5", "5B9BD5"),
            ("accent6", "70AD47"),
            ("hlink", "0563C1"),
            ("folHlink", "954F72"),
        ] {
            if let Some(rgb) = parse_hex_rgb(hex) {
                scheme.insert(name.to_owned(), rgb);
            }
        }
        let mut map = BTreeMap::new();
        for (from, to) in [
            ("bg1", "lt1"),
            ("tx1", "dk1"),
            ("bg2", "lt2"),
            ("tx2", "dk2"),
            ("accent1", "accent1"),
            ("accent2", "accent2"),
            ("accent3", "accent3"),
            ("accent4", "accent4"),
            ("accent5", "accent5"),
            ("accent6", "accent6"),
            ("hlink", "hlink"),
            ("folHlink", "folHlink"),
        ] {
            map.insert(from.to_owned(), to.to_owned());
        }
        Self {
            scheme,
            map,
            major_font: None,
            minor_font: None,
        }
    }
}

impl ThemeColors {
    /// Parses `a:theme` (`themeElements/clrScheme` and `fontScheme`).
    pub(crate) fn from_theme_xml(theme: &Node) -> Self {
        let mut out = Self::default();
        if let Some(elements) = theme.child("themeElements") {
            if let Some(clr_scheme) = elements.child("clrScheme") {
                for slot in &clr_scheme.children {
                    if let Some(rgb) = extract_raw_color(slot) {
                        out.scheme.insert(slot.name.clone(), rgb);
                    }
                }
            }
            if let Some(font_scheme) = elements.child("fontScheme") {
                if let Some(major) = font_scheme
                    .child("majorFont")
                    .and_then(|f| f.child("latin"))
                    .and_then(|l| l.attr("typeface"))
                    .filter(|s| !s.is_empty())
                {
                    out.major_font = Some(major.to_owned());
                }
                if let Some(minor) = font_scheme
                    .child("minorFont")
                    .and_then(|f| f.child("latin"))
                    .and_then(|l| l.attr("typeface"))
                    .filter(|s| !s.is_empty())
                {
                    out.minor_font = Some(minor.to_owned());
                }
            }
        }
        out
    }

    /// Applies `p:clrMap` or `p:clrMapOvr/a:overrideClrMapping` attributes.
    pub(crate) fn apply_clr_map(&mut self, node: &Node) {
        for (k, v) in &node.attrs {
            if !k.starts_with("xmlns") {
                let key = crate::xml::local(k);
                self.map.insert(key.to_owned(), v.clone());
            }
        }
    }

    pub(crate) fn resolve_scheme(&self, name: &str) -> Option<Rgb> {
        let mapped = self.map.get(name).map_or(name, String::as_str);
        self.scheme
            .get(mapped)
            .or_else(|| self.scheme.get(name))
            .copied()
    }

    /// Resolves Excel `theme` index (0..12) to its theme color slot.
    pub(crate) fn excel_theme_index(&self, index: usize) -> Option<Rgb> {
        const SLOTS: [&str; 12] = [
            "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5",
            "accent6", "hlink", "folHlink",
        ];
        SLOTS.get(index).and_then(|s| self.scheme.get(*s).copied())
    }

    /// Resolves `+mj-lt` / `+mn-lt` theme font placeholders.
    pub(crate) fn resolve_font<'a>(&'a self, typeface: &'a str) -> Option<&'a str> {
        match typeface {
            "+mj-lt" | "+mj-ea" | "+mj-cs" => self.major_font.as_deref(),
            "+mn-lt" | "+mn-ea" | "+mn-cs" => self.minor_font.as_deref(),
            "" => None,
            other => Some(other),
        }
    }

    /// Default chart accent palette color for series index `idx`.
    pub(crate) fn chart_accent(&self, idx: usize) -> Rgb {
        const NAMES: [&str; 6] = [
            "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
        ];
        self.resolve_scheme(NAMES[idx % NAMES.len()])
            .unwrap_or([0.27, 0.45, 0.77])
    }
}

/// Parses `RRGGBB` or `AARRGGBB` (ignoring leading `#`).
pub(crate) fn parse_hex_rgb(raw: &str) -> Option<Rgb> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if !hex.is_ascii() {
        return None;
    }
    let rgb = match hex.len() {
        6 => hex,
        8 => &hex[2..],
        _ => return None,
    };
    let r = u8::from_str_radix(&rgb[0..2], 16).ok()?;
    let g = u8::from_str_radix(&rgb[2..4], 16).ok()?;
    let b = u8::from_str_radix(&rgb[4..6], 16).ok()?;
    Some([
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    ])
}

fn extract_raw_color(parent: &Node) -> Option<Rgb> {
    if let Some(srgb) = parent.child("srgbClr") {
        return srgb.attr("val").and_then(parse_hex_rgb);
    }
    if let Some(sys) = parent.child("sysClr") {
        return sys
            .attr("lastClr")
            .and_then(parse_hex_rgb)
            .or_else(|| match sys.attr("val") {
                Some("windowText") => Some(BLACK),
                Some("window") => Some(WHITE),
                _ => None,
            });
    }
    None
}

/// Resolves a `DrawingML` color inside a fill/line/color container (`a:srgbClr`, `a:schemeClr`,
/// `a:sysClr`, `a:prstClr`) including `lumMod`/`lumOff`/`tint`/`shade` transforms.
pub(crate) fn resolve_dml_color(container: &Node, theme: &ThemeColors) -> Option<Rgb> {
    let (base, color_node) = if let Some(n) = container.child("srgbClr") {
        (n.attr("val").and_then(parse_hex_rgb)?, n)
    } else if let Some(n) = container.child("schemeClr") {
        let key = n.attr("val")?;
        let base = if key == "phClr" {
            theme.resolve_scheme("accent1").unwrap_or(BLACK)
        } else {
            theme.resolve_scheme(key)?
        };
        (base, n)
    } else if let Some(n) = container.child("sysClr") {
        let base = n.attr("lastClr").and_then(parse_hex_rgb).unwrap_or(BLACK);
        (base, n)
    } else {
        let n = container.child("prstClr")?;
        (preset_color(n.attr("val")?)?, n)
    };
    Some(apply_dml_transforms(base, color_node))
}

/// Applies `a:tint`, `a:shade`, `a:lumMod`, `a:lumOff` (in 1/100,000ths) on an RGB color.
pub(crate) fn apply_dml_transforms(mut rgb: Rgb, color_node: &Node) -> Rgb {
    for child in &color_node.children {
        let Some(raw) = child.attr("val").and_then(|v| v.parse::<i64>().ok()) else {
            continue;
        };
        let factor = (raw as f64 / 100_000.0).clamp(-2.0, 2.0);
        match child.name.as_str() {
            "tint" => {
                let f = factor.clamp(0.0, 1.0);
                for c in &mut rgb {
                    *c = (*c * f + (1.0 - f)).clamp(0.0, 1.0);
                }
            }
            "shade" => {
                let f = factor.clamp(0.0, 1.0);
                for c in &mut rgb {
                    *c = (*c * f).clamp(0.0, 1.0);
                }
            }
            "lumMod" => {
                let (h, s, l) = rgb_to_hsl(rgb);
                rgb = hsl_to_rgb(h, s, (l * factor).clamp(0.0, 1.0));
            }
            "lumOff" => {
                let (h, s, l) = rgb_to_hsl(rgb);
                rgb = hsl_to_rgb(h, s, (l + factor).clamp(0.0, 1.0));
            }
            _ => (),
        }
    }
    rgb
}

/// Applies Excel `tint` (`-1.0..=1.0`) in HSL luminance space (ECMA-376 §18.8.19).
pub(crate) fn apply_excel_tint(rgb: Rgb, tint: f64) -> Rgb {
    if !tint.is_finite() || tint == 0.0 {
        return rgb;
    }
    let t = tint.clamp(-1.0, 1.0);
    let (h, s, l) = rgb_to_hsl(rgb);
    let new_l = if t < 0.0 {
        l * (1.0 + t)
    } else {
        l * (1.0 - t) + t
    };
    hsl_to_rgb(h, s, new_l.clamp(0.0, 1.0))
}

fn rgb_to_hsl([r, g, b]: Rgb) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = f64::midpoint(max, min);
    let d = max - min;
    if d < 1e-12 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - r).abs() < 1e-12 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < 1e-12 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;
    (h, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> Rgb {
    if s < 1e-12 {
        return [l, l, l];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [
        hue(h + 1.0 / 3.0).clamp(0.0, 1.0),
        hue(h).clamp(0.0, 1.0),
        hue(h - 1.0 / 3.0).clamp(0.0, 1.0),
    ]
}

/// Standard Word `w:highlight` named colors (ECMA-376 §17.18.40).
pub(crate) fn word_highlight(name: &str) -> Option<Rgb> {
    let hex = match name {
        "yellow" => "FFFF00",
        "green" => "00FF00",
        "cyan" => "00FFFF",
        "magenta" => "FF00FF",
        "blue" => "0000FF",
        "red" => "FF0000",
        "darkBlue" => "000080",
        "darkCyan" => "008080",
        "darkGreen" => "008000",
        "darkMagenta" => "800080",
        "darkRed" => "800000",
        "darkYellow" => "808000",
        "darkGray" => "808080",
        "lightGray" => "C0C0C0",
        "black" => "000000",
        "white" => "FFFFFF",
        _ => return None,
    };
    parse_hex_rgb(hex)
}

/// Common `DrawingML` preset colors (`a:prstClr`).
pub(crate) fn preset_color(name: &str) -> Option<Rgb> {
    let hex = match name {
        "black" => "000000",
        "white" => "FFFFFF",
        "red" => "FF0000",
        "green" => "008000",
        "lime" => "00FF00",
        "blue" => "0000FF",
        "yellow" => "FFFF00",
        "cyan" | "aqua" => "00FFFF",
        "magenta" | "fuchsia" => "FF00FF",
        "gray" | "grey" => "808080",
        "silver" | "ltGray" => "C0C0C0",
        "dkGray" => "A9A9A9",
        "navy" => "000080",
        "teal" => "008080",
        "purple" => "800080",
        "maroon" => "800000",
        "olive" => "808000",
        "orange" => "FFA500",
        _ => return None,
    };
    parse_hex_rgb(hex)
}

/// Standard Excel legacy indexed color palette (ECMA-376 §18.8.27, indices 0..=63).
pub(crate) fn excel_indexed_color(idx: usize) -> Option<Rgb> {
    const TABLE: [&str; 64] = [
        "000000", "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "000000",
        "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF", "800000", "008000",
        "000080", "808000", "800080", "008080", "C0C0C0", "808080", "9999FF", "993366", "FFFFCC",
        "CCFFFF", "660066", "FF8080", "0066CC", "CCCCFF", "000080", "FF00FF", "FFFF00", "00FFFF",
        "800080", "800000", "008080", "0000FF", "00CCFF", "CCFFFF", "CCFFCC", "FFFF99", "99CCFF",
        "FF99CC", "CC99FF", "FFCC99", "3366FF", "33CCCC", "99CC00", "FFCC00", "FF9900", "FF6600",
        "666699", "969696", "003366", "339966", "003300", "333300", "993300", "993366", "333399",
        "333333",
    ];
    if idx == 64 {
        return Some(BLACK);
    }
    if idx == 65 {
        return Some(WHITE);
    }
    TABLE.get(idx).and_then(|hex| parse_hex_rgb(hex))
}
