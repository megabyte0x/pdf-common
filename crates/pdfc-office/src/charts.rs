//! `DrawingML` cached bar/column and line chart renderer (`c:chartSpace`).
use crate::color::{BLACK, Rgb, ThemeColors, WHITE, resolve_dml_color};
use crate::numfmt::format_number;
use crate::text::Canvas;
use crate::xml::Node;
use crate::{Error, Result, invalid};
use std::collections::BTreeMap;

const MAX_SERIES: usize = 64;
const MAX_POINTS: usize = 1024;
const GRID_GRAY: Rgb = [0.85, 0.85, 0.85];
const AXIS_GRAY: Rgb = [0.35, 0.35, 0.35];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChartType {
    Column,
    Bar,
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grouping {
    Standard,
    Stacked,
    PercentStacked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LegendPos {
    Right,
    Left,
    Top,
    Bottom,
}

struct SeriesData {
    name: String,
    values: Vec<Option<f64>>,
    color: Rgb,
    show_markers: bool,
}

struct ParsedChart {
    kind: ChartType,
    grouping: Grouping,
    title: Option<String>,
    legend: Option<LegendPos>,
    categories: Vec<String>,
    series: Vec<SeriesData>,
    show_values: bool,
    val_min: Option<f64>,
    val_max: Option<f64>,
    val_fmt: Option<String>,
    cat_axis_title: Option<String>,
    val_axis_title: Option<String>,
    bg_color: Option<Rgb>,
    border_color: Option<Rgb>,
}

/// Parses and renders a `c:chartSpace` XML tree into `rect` (`[x, y_pdf, w, h]`).
pub(crate) fn render_chart(
    canvas: &mut Canvas<'_>,
    page: usize,
    rect: [f64; 4],
    chart_space: &Node,
    theme: &ThemeColors,
) -> Result<()> {
    let chart = parse_chart(chart_space, theme)?;
    draw_chart(canvas, page, rect, &chart)
}

fn parse_chart(space: &Node, theme: &ThemeColors) -> Result<ParsedChart> {
    let chart = space.child("chart").ok_or_else(invalid)?;
    let plot_area = chart.child("plotArea").ok_or_else(invalid)?;

    let (kind, plot_node) = if let Some(bar) = plot_area.child("barChart") {
        let dir = bar
            .child("barDir")
            .and_then(|n| n.local_token("val"))
            .unwrap_or("col");
        let k = match dir {
            "bar" => ChartType::Bar,
            "col" => ChartType::Column,
            _ => return Err(Error::Unsupported("bar chart direction")),
        };
        (k, bar)
    } else if let Some(line) = plot_area.child("lineChart") {
        (ChartType::Line, line)
    } else {
        return Err(Error::Unsupported("chart type"));
    };

    let grouping = match plot_node
        .child("grouping")
        .and_then(|n| n.local_token("val"))
    {
        Some("stacked") => Grouping::Stacked,
        Some("percentStacked") => Grouping::PercentStacked,
        _ => Grouping::Standard,
    };

    let chart_show_val = plot_node
        .child("dLbls")
        .and_then(|d| d.child("showVal"))
        .and_then(|s| s.local_boolean("val", false).ok())
        .unwrap_or(false);

    let mut categories: Vec<String> = Vec::new();
    let mut series = Vec::new();
    for (idx, ser) in plot_node.named("ser").enumerate() {
        if series.len() >= MAX_SERIES {
            return Err(Error::Limit("chart series"));
        }
        let name = extract_series_name(ser).unwrap_or_else(|| format!("Series {}", idx + 1));
        if categories.is_empty()
            && let Some(cat) = ser.child("cat")
        {
            categories = extract_categories(cat)?;
        }
        let val_node = ser
            .child("val")
            .ok_or(Error::Unsupported("chart without cached values"))?;
        let values = extract_values(val_node)?;
        if values.is_empty() {
            return Err(Error::Unsupported("chart without cached values"));
        }
        let color = ser
            .child("spPr")
            .and_then(|sp| {
                sp.child("solidFill")
                    .and_then(|f| resolve_dml_color(f, theme))
                    .or_else(|| {
                        sp.child("ln")
                            .and_then(|ln| ln.child("solidFill"))
                            .and_then(|f| resolve_dml_color(f, theme))
                    })
            })
            .unwrap_or_else(|| theme.chart_accent(idx));
        let show_markers = ser
            .child("marker")
            .and_then(|m| m.child("symbol"))
            .and_then(|s| s.local_token("val"))
            .is_some_and(|v| v != "none");
        series.push(SeriesData {
            name,
            values,
            color,
            show_markers,
        });
    }

    if series.is_empty() {
        return Err(Error::Unsupported("empty chart"));
    }

    let max_pts = series
        .iter()
        .map(|s| s.values.len())
        .max()
        .unwrap_or(0)
        .max(categories.len());
    if categories.len() < max_pts {
        for i in categories.len()..max_pts {
            categories.push((i + 1).to_string());
        }
    }

    let title = chart.child("title").and_then(extract_title);
    let legend = chart.child("legend").map(|l| {
        match l
            .child("legendPos")
            .and_then(|p| p.local_token("val"))
            .unwrap_or("r")
        {
            "l" => LegendPos::Left,
            "t" => LegendPos::Top,
            "b" => LegendPos::Bottom,
            _ => LegendPos::Right,
        }
    });

    let mut val_min = None;
    let mut val_max = None;
    let mut val_fmt = None;
    let mut val_axis_title = None;
    if let Some(val_ax) = plot_area.child("valAx") {
        if let Some(sc) = val_ax.child("scaling") {
            val_min = sc
                .child("min")
                .and_then(|m| m.local_attr("val"))
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite());
            val_max = sc
                .child("max")
                .and_then(|m| m.local_attr("val"))
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite());
        }
        val_fmt = val_ax
            .child("numFmt")
            .and_then(|n| n.local_attr("formatCode"))
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("General"))
            .map(str::to_owned);
        val_axis_title = val_ax.child("title").and_then(extract_title);
    }
    let cat_axis_title = plot_area
        .child("catAx")
        .and_then(|a| a.child("title"))
        .and_then(extract_title);

    let bg_color = space
        .child("spPr")
        .and_then(|sp| sp.child("solidFill"))
        .and_then(|f| resolve_dml_color(f, theme));
    let border_color = space
        .child("spPr")
        .and_then(|sp| sp.child("ln"))
        .and_then(|ln| ln.child("solidFill"))
        .and_then(|f| resolve_dml_color(f, theme));

    Ok(ParsedChart {
        kind,
        grouping,
        title,
        legend,
        categories,
        series,
        show_values: chart_show_val,
        val_min,
        val_max,
        val_fmt,
        cat_axis_title,
        val_axis_title,
        bg_color,
        border_color,
    })
}

fn extract_title(title: &Node) -> Option<String> {
    let tx = title.child("tx")?;
    if let Some(rich) = tx.child("rich") {
        let mut out = String::new();
        let _ = rich.visit(&mut |n| {
            if n.name == "t" {
                out.push_str(&n.text);
            }
            Ok(())
        });
        let trimmed = out.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(cache) = tx.child("strRef").and_then(|r| r.child("strCache"))
        && let Some(v) = cache.child("pt").and_then(|p| p.child("v"))
    {
        let trimmed = v.text.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    None
}

fn extract_series_name(ser: &Node) -> Option<String> {
    let tx = ser.child("tx")?;
    if let Some(v) = tx.child("v") {
        return (!v.text.is_empty()).then(|| v.text.clone());
    }
    tx.child("strRef")
        .and_then(|r| r.child("strCache"))
        .and_then(|c| c.child("pt"))
        .and_then(|p| p.child("v"))
        .map(|v| v.text.clone())
        .filter(|s| !s.is_empty())
}

fn extract_categories(cat: &Node) -> Result<Vec<String>> {
    let cache = cat
        .child("strRef")
        .and_then(|r| r.child("strCache"))
        .or_else(|| cat.child("strLit"))
        .or_else(|| cat.child("numRef").and_then(|r| r.child("numCache")))
        .or_else(|| cat.child("numLit"));
    let Some(cache) = cache else {
        if cat.child("strRef").is_some() || cat.child("numRef").is_some() {
            return Err(Error::Unsupported("chart without cached categories"));
        }
        return Ok(Vec::new());
    };
    let mut map: BTreeMap<usize, String> = BTreeMap::new();
    let mut max_idx = 0usize;
    for pt in cache.named("pt") {
        let idx = pt
            .local_attr("idx")
            .ok_or_else(invalid)?
            .parse::<usize>()
            .map_err(|_| invalid())?;
        if idx >= MAX_POINTS {
            return Err(Error::Limit("chart points"));
        }
        let val = pt.child("v").map_or("", |v| v.text.as_str()).to_owned();
        max_idx = max_idx.max(idx + 1);
        map.insert(idx, val);
    }
    let mut out = Vec::with_capacity(max_idx);
    for i in 0..max_idx {
        out.push(map.remove(&i).unwrap_or_default());
    }
    Ok(out)
}

fn extract_values(val_node: &Node) -> Result<Vec<Option<f64>>> {
    let cache = val_node
        .child("numRef")
        .and_then(|r| r.child("numCache"))
        .or_else(|| val_node.child("numLit"))
        .ok_or(Error::Unsupported("chart without cached values"))?;
    let mut map: BTreeMap<usize, f64> = BTreeMap::new();
    let mut max_idx = 0usize;
    if let Some(cnt) = cache
        .child("ptCount")
        .and_then(|c| c.local_attr("val"))
        .and_then(|v| v.parse::<usize>().ok())
    {
        if cnt > MAX_POINTS {
            return Err(Error::Limit("chart points"));
        }
        max_idx = cnt;
    }
    for pt in cache.named("pt") {
        let idx = pt
            .local_attr("idx")
            .ok_or_else(invalid)?
            .parse::<usize>()
            .map_err(|_| invalid())?;
        if idx >= MAX_POINTS {
            return Err(Error::Limit("chart points"));
        }
        let raw = pt.child("v").map_or("", |v| v.text.as_str()).trim();
        if !raw.is_empty() {
            let num = raw.parse::<f64>().map_err(|_| invalid())?;
            if !num.is_finite() {
                return Err(invalid());
            }
            map.insert(idx, num);
        }
        max_idx = max_idx.max(idx + 1);
    }
    if map.is_empty() {
        return Err(Error::Unsupported("chart without cached values"));
    }
    let mut out = Vec::with_capacity(max_idx);
    for i in 0..max_idx {
        out.push(map.get(&i).copied());
    }
    Ok(out)
}

fn nice_axis_bounds(raw_min: f64, raw_max: f64, force_zero: bool) -> (f64, f64, f64) {
    let lo = if force_zero {
        raw_min.min(0.0)
    } else {
        raw_min
    };
    let mut hi = if force_zero {
        raw_max.max(0.0)
    } else {
        raw_max
    };
    if !lo.is_finite() || !hi.is_finite() {
        return (0.0, 1.0, 0.25);
    }
    let scale = lo.abs().max(hi.abs()).max(1.0);
    if hi <= lo || (hi - lo) <= scale * 1e-12 {
        let pad = (scale * 0.1).max(1.0);
        hi = lo + pad;
    }
    let span = hi - lo;
    if !span.is_finite() || span <= 0.0 {
        return (0.0, 1.0, 0.25);
    }
    let rough_step = span / 4.0;
    let mag = 10.0_f64.powf(rough_step.abs().log10().floor());
    let norm = rough_step / mag;
    let step = if !mag.is_finite() || mag <= 0.0 || !norm.is_finite() {
        span / 4.0
    } else if norm <= 1.0 {
        mag
    } else if norm <= 2.0 {
        2.0 * mag
    } else if norm <= 5.0 {
        5.0 * mag
    } else {
        10.0 * mag
    };
    if !step.is_finite() || step <= 0.0 {
        return (lo, hi, span / 4.0);
    }
    let snapped_lo = (lo / step).floor() * step;
    let snapped_hi = (hi / step).ceil() * step;
    if snapped_lo.is_finite() && snapped_hi.is_finite() && snapped_hi > snapped_lo {
        (snapped_lo, snapped_hi, step)
    } else {
        (lo, hi, step)
    }
}

fn format_tick(val: f64, fmt: Option<&str>, percent: bool) -> String {
    if !val.is_finite() {
        return "#NUM!".to_owned();
    }
    if percent {
        let pct = (val * 100.0).round();
        if pct.abs() < 1e15 {
            return format!("{}%", pct as i64);
        }
        return format!("{pct:.1}%");
    }
    if let Some(code) = fmt {
        return format_number(val, code, false).text;
    }
    if (val - val.round()).abs() < 1e-6 && val.abs() < 1e9 {
        format!("{}", val.round() as i64)
    } else {
        format!("{val:.1}")
    }
}

fn draw_chart(
    canvas: &mut Canvas<'_>,
    page: usize,
    [x, y, w, h]: [f64; 4],
    chart: &ParsedChart,
) -> Result<()> {
    if w < 60.0 || h < 50.0 {
        return Err(Error::Unsupported("chart box too small"));
    }

    // Background & border.
    canvas.rect(page, [x, y, w, h], chart.bg_color.unwrap_or(WHITE), true)?;
    canvas.stroke_rect(
        page,
        [x, y, w, h],
        0.6,
        chart.border_color.unwrap_or(GRID_GRAY),
    )?;

    let pad = 8.0;
    let mut top = y + h - pad;
    let mut bot = y + pad;
    let mut left = x + pad;
    let mut right = x + w - pad;

    // Title
    if let Some(title) = &chart.title {
        let size = 11.0_f64.min(h * 0.08).max(7.0);
        let font = canvas.catalog.resolve(None, true, false, title)?;
        let tw = canvas.catalog.width(font, title, size)?;
        let tx = x + ((w - tw) * 0.5).max(pad);
        let ty = top - size;
        canvas.text(page, font, size, [tx, ty], BLACK, title)?;
        top -= size + 6.0;
    }

    // Legend
    let legend_size = 7.5_f64;
    if let Some(pos) = chart.legend {
        match pos {
            LegendPos::Right => {
                let lw = (w * 0.22).clamp(48.0, 120.0);
                draw_vertical_legend(
                    canvas,
                    page,
                    right - lw + 4.0,
                    top,
                    lw - 4.0,
                    legend_size,
                    &chart.series,
                )?;
                right -= lw;
            }
            LegendPos::Left => {
                let lw = (w * 0.22).clamp(48.0, 120.0);
                draw_vertical_legend(
                    canvas,
                    page,
                    left,
                    top,
                    lw - 4.0,
                    legend_size,
                    &chart.series,
                )?;
                left += lw;
            }
            LegendPos::Top => {
                draw_horizontal_legend(
                    canvas,
                    page,
                    left,
                    top - legend_size,
                    right - left,
                    legend_size,
                    &chart.series,
                )?;
                top -= legend_size + 8.0;
            }
            LegendPos::Bottom => {
                draw_horizontal_legend(
                    canvas,
                    page,
                    left,
                    bot + 2.0,
                    right - left,
                    legend_size,
                    &chart.series,
                )?;
                bot += legend_size + 10.0;
            }
        }
    }

    // Axis titles & tick label margins.
    if let Some(t) = &chart.cat_axis_title {
        let size = 7.5;
        let font = canvas.catalog.resolve(None, false, false, t)?;
        let tw = canvas.catalog.width(font, t, size)?;
        canvas.text(
            page,
            font,
            size,
            [left + ((right - left - tw) * 0.5).max(0.0), bot],
            BLACK,
            t,
        )?;
        bot += size + 4.0;
    }
    if let Some(t) = &chart.val_axis_title {
        let size = 7.5;
        let font = canvas.catalog.resolve(None, false, false, t)?;
        canvas.text(page, font, size, [left, top - size], BLACK, t)?;
        top -= size + 4.0;
    }

    let label_size = 7.0;
    let plot_left = left
        + if chart.kind == ChartType::Bar {
            54.0
        } else {
            36.0
        };
    let plot_bot = bot + 18.0;
    let plot_right = right - 6.0;
    let plot_top = top - 6.0;
    let plot_w = plot_right - plot_left;
    let plot_h = plot_top - plot_bot;
    if plot_w < 20.0 || plot_h < 20.0 {
        return Err(Error::Unsupported("chart plot area too small"));
    }

    // Compute value range across series (respecting stacking / percent stacking).
    let n_cat = chart.categories.len().max(1);
    let is_pct = chart.grouping == Grouping::PercentStacked;
    let (v_min, v_max, step) = if is_pct {
        (0.0, 1.0, 0.25)
    } else {
        let mut rmin = f64::INFINITY;
        let mut rmax = f64::NEG_INFINITY;
        let mut has_val = false;
        match chart.grouping {
            Grouping::Stacked => {
                for ci in 0..n_cat {
                    let mut pos_sum = 0.0;
                    let mut neg_sum = 0.0;
                    let mut cat_has_val = false;
                    for s in &chart.series {
                        if let Some(v) = s.values.get(ci).copied().flatten() {
                            cat_has_val = true;
                            if v >= 0.0 {
                                pos_sum += v;
                            } else {
                                neg_sum += v;
                            }
                        }
                    }
                    if cat_has_val {
                        if !pos_sum.is_finite() || !neg_sum.is_finite() {
                            return Err(Error::Invalid("chart stacked value overflow".into()));
                        }
                        has_val = true;
                        rmin = rmin.min(neg_sum);
                        rmax = rmax.max(pos_sum);
                    }
                }
            }
            _ => {
                for s in &chart.series {
                    for &v in s.values.iter().flatten() {
                        if !v.is_finite() {
                            return Err(Error::Invalid("non-finite chart value".into()));
                        }
                        has_val = true;
                        rmin = rmin.min(v);
                        rmax = rmax.max(v);
                    }
                }
            }
        }
        if !has_val {
            rmin = 0.0;
            rmax = 1.0;
        } else if !rmin.is_finite() || !rmax.is_finite() {
            return Err(Error::Invalid("non-finite chart range".into()));
        }
        let (mut lo, mut hi, st) = nice_axis_bounds(rmin, rmax, chart.kind != ChartType::Line);
        if let Some(min_ov) = chart.val_min {
            lo = min_ov;
        }
        if let Some(max_ov) = chart.val_max {
            hi = max_ov;
        }
        if !lo.is_finite() || !hi.is_finite() {
            return Err(Error::Invalid("non-finite chart axis bounds".into()));
        }
        if hi <= lo {
            let pad = (lo.abs() * 0.1).max(1.0);
            hi = lo + pad;
        }
        let span = hi - lo;
        if !span.is_finite() || span <= 0.0 {
            return Err(Error::Invalid("chart axis span overflow".into()));
        }
        (lo, hi, st.max(span / 8.0))
    };

    let map_val = |v: f64| -> f64 { ((v - v_min) / (v_max - v_min)).clamp(0.0, 1.0) };

    // Draw axes, gridlines, and tick labels.
    match chart.kind {
        ChartType::Column | ChartType::Line => {
            // Horizontal gridlines & Y value ticks.
            let ticks = (((v_max - v_min) / step).round() as usize).clamp(1, 10);
            for t in 0..=ticks {
                let frac = t as f64 / ticks as f64;
                let v = v_min + frac * (v_max - v_min);
                let gy = plot_bot + frac * plot_h;
                canvas.line(page, [plot_left, gy], [plot_right, gy], 0.4, GRID_GRAY)?;
                let lbl = format_tick(v, chart.val_fmt.as_deref(), is_pct);
                let font = canvas.catalog.resolve(None, false, false, &lbl)?;
                let lw = canvas.catalog.width(font, &lbl, label_size)?;
                canvas.text(
                    page,
                    font,
                    label_size,
                    [(plot_left - lw - 4.0).max(x + 2.0), gy - label_size * 0.35],
                    AXIS_GRAY,
                    &lbl,
                )?;
            }
            // Axes
            canvas.line(
                page,
                [plot_left, plot_bot],
                [plot_right, plot_bot],
                0.8,
                AXIS_GRAY,
            )?;
            canvas.line(
                page,
                [plot_left, plot_bot],
                [plot_left, plot_top],
                0.8,
                AXIS_GRAY,
            )?;

            // Category labels along X axis.
            let slot_w = plot_w / n_cat as f64;
            for (ci, cat) in chart.categories.iter().enumerate() {
                if cat.is_empty() {
                    continue;
                }
                let font = canvas.catalog.resolve(None, false, false, cat)?;
                let lw = canvas.catalog.width(font, cat, label_size)?;
                let cx = plot_left + (ci as f64 + 0.5) * slot_w - lw * 0.5;
                canvas.text(
                    page,
                    font,
                    label_size,
                    [
                        cx.clamp(plot_left, plot_right - lw.min(plot_w)),
                        plot_bot - label_size - 4.0,
                    ],
                    AXIS_GRAY,
                    cat,
                )?;
            }

            if chart.kind == ChartType::Column {
                draw_column_series(
                    canvas,
                    page,
                    [plot_left, plot_bot, plot_w, plot_h],
                    chart,
                    &map_val,
                    v_min,
                    v_max,
                )?;
            } else {
                draw_line_series(
                    canvas,
                    page,
                    [plot_left, plot_bot, plot_w, plot_h],
                    chart,
                    &map_val,
                )?;
            }
        }
        ChartType::Bar => {
            // Vertical gridlines & X value ticks.
            let ticks = (((v_max - v_min) / step).round() as usize).clamp(1, 10);
            for t in 0..=ticks {
                let frac = t as f64 / ticks as f64;
                let v = v_min + frac * (v_max - v_min);
                let gx = plot_left + frac * plot_w;
                canvas.line(page, [gx, plot_bot], [gx, plot_top], 0.4, GRID_GRAY)?;
                let lbl = format_tick(v, chart.val_fmt.as_deref(), is_pct);
                let font = canvas.catalog.resolve(None, false, false, &lbl)?;
                let lw = canvas.catalog.width(font, &lbl, label_size)?;
                canvas.text(
                    page,
                    font,
                    label_size,
                    [gx - lw * 0.5, plot_bot - label_size - 4.0],
                    AXIS_GRAY,
                    &lbl,
                )?;
            }
            canvas.line(
                page,
                [plot_left, plot_bot],
                [plot_right, plot_bot],
                0.8,
                AXIS_GRAY,
            )?;
            canvas.line(
                page,
                [plot_left, plot_bot],
                [plot_left, plot_top],
                0.8,
                AXIS_GRAY,
            )?;

            // Category labels along Y axis (top-down order matching Excel bar charts).
            let slot_h = plot_h / n_cat as f64;
            for (ci, cat) in chart.categories.iter().enumerate() {
                if cat.is_empty() {
                    continue;
                }
                let font = canvas.catalog.resolve(None, false, false, cat)?;
                let lw = canvas.catalog.width(font, cat, label_size)?;
                let cy = plot_top - (ci as f64 + 0.5) * slot_h - label_size * 0.35;
                canvas.text(
                    page,
                    font,
                    label_size,
                    [(plot_left - lw - 4.0).max(x + 2.0), cy],
                    AXIS_GRAY,
                    cat,
                )?;
            }

            draw_bar_series(
                canvas,
                page,
                [plot_left, plot_bot, plot_w, plot_h],
                chart,
                &map_val,
                v_min,
                v_max,
            )?;
        }
    }

    Ok(())
}

fn draw_column_series(
    canvas: &mut Canvas<'_>,
    page: usize,
    [px, py, pw, ph]: [f64; 4],
    chart: &ParsedChart,
    map_val: &impl Fn(f64) -> f64,
    v_min: f64,
    v_max: f64,
) -> Result<()> {
    let n_cat = chart.categories.len().max(1);
    let n_ser = chart.series.len().max(1);
    let slot_w = pw / n_cat as f64;
    let zero_y = py + map_val(0.0_f64.clamp(v_min, v_max)) * ph;

    match chart.grouping {
        Grouping::Standard => {
            let group_w = slot_w * 0.72;
            let bar_w = (group_w / n_ser as f64).max(2.0);
            for ci in 0..n_cat {
                let gx = px + ci as f64 * slot_w + (slot_w - group_w) * 0.5;
                for (si, ser) in chart.series.iter().enumerate() {
                    let Some(val) = ser.values.get(ci).copied().flatten() else {
                        continue;
                    };
                    let vy = py + map_val(val) * ph;
                    let bx = gx + si as f64 * bar_w;
                    let (by, bh) = if vy >= zero_y {
                        (zero_y, (vy - zero_y).max(0.5))
                    } else {
                        (vy, (zero_y - vy).max(0.5))
                    };
                    canvas.rect(page, [bx, by, (bar_w - 1.0).max(1.0), bh], ser.color, true)?;
                    if chart.show_values {
                        let lbl = format_tick(val, chart.val_fmt.as_deref(), false);
                        let font = canvas.catalog.resolve(None, false, false, &lbl)?;
                        let lw = canvas.catalog.width(font, &lbl, 6.5)?;
                        canvas.text(
                            page,
                            font,
                            6.5,
                            [bx + (bar_w - lw) * 0.5, by + bh + 2.0],
                            BLACK,
                            &lbl,
                        )?;
                    }
                }
            }
        }
        Grouping::Stacked | Grouping::PercentStacked => {
            let bar_w = (slot_w * 0.56).max(2.0);
            for ci in 0..n_cat {
                let bx = px + ci as f64 * slot_w + (slot_w - bar_w) * 0.5;
                let total_abs: f64 = chart
                    .series
                    .iter()
                    .filter_map(|s| s.values.get(ci).copied().flatten())
                    .map(f64::abs)
                    .sum();
                let mut pos_acc = 0.0;
                let mut neg_acc = 0.0;
                for ser in &chart.series {
                    let Some(raw) = ser.values.get(ci).copied().flatten() else {
                        continue;
                    };
                    let val = if chart.grouping == Grouping::PercentStacked {
                        if total_abs > 0.0 {
                            raw.abs() / total_abs
                        } else {
                            0.0
                        }
                    } else {
                        raw
                    };
                    let (y0, y1) = if val >= 0.0 {
                        let a = py + map_val(pos_acc) * ph;
                        pos_acc += val;
                        let b = py + map_val(pos_acc) * ph;
                        (a, b)
                    } else {
                        let a = py + map_val(neg_acc) * ph;
                        neg_acc += val;
                        let b = py + map_val(neg_acc) * ph;
                        (b, a)
                    };
                    if y1 > y0 {
                        canvas.rect(page, [bx, y0, bar_w, y1 - y0], ser.color, true)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn draw_bar_series(
    canvas: &mut Canvas<'_>,
    page: usize,
    [px, py, pw, ph]: [f64; 4],
    chart: &ParsedChart,
    map_val: &impl Fn(f64) -> f64,
    v_min: f64,
    v_max: f64,
) -> Result<()> {
    let n_cat = chart.categories.len().max(1);
    let n_ser = chart.series.len().max(1);
    let slot_h = ph / n_cat as f64;
    let zero_x = px + map_val(0.0_f64.clamp(v_min, v_max)) * pw;

    match chart.grouping {
        Grouping::Standard => {
            let group_h = slot_h * 0.72;
            let bar_h = (group_h / n_ser as f64).max(2.0);
            for ci in 0..n_cat {
                let g_top = py + ph - ci as f64 * slot_h - (slot_h - group_h) * 0.5;
                for (si, ser) in chart.series.iter().enumerate() {
                    let Some(val) = ser.values.get(ci).copied().flatten() else {
                        continue;
                    };
                    let vx = px + map_val(val) * pw;
                    let by = g_top - (si as f64 + 1.0) * bar_h;
                    let (bx, bw) = if vx >= zero_x {
                        (zero_x, (vx - zero_x).max(0.5))
                    } else {
                        (vx, (zero_x - vx).max(0.5))
                    };
                    canvas.rect(page, [bx, by, bw, (bar_h - 1.0).max(1.0)], ser.color, true)?;
                    if chart.show_values {
                        let lbl = format_tick(val, chart.val_fmt.as_deref(), false);
                        let font = canvas.catalog.resolve(None, false, false, &lbl)?;
                        canvas.text(page, font, 6.5, [bx + bw + 3.0, by + 1.0], BLACK, &lbl)?;
                    }
                }
            }
        }
        Grouping::Stacked | Grouping::PercentStacked => {
            let bar_h = (slot_h * 0.56).max(2.0);
            for ci in 0..n_cat {
                let by = py + ph - (ci as f64 + 0.5) * slot_h - bar_h * 0.5;
                let total_abs: f64 = chart
                    .series
                    .iter()
                    .filter_map(|s| s.values.get(ci).copied().flatten())
                    .map(f64::abs)
                    .sum();
                let mut pos_acc = 0.0;
                let mut neg_acc = 0.0;
                for ser in &chart.series {
                    let Some(raw) = ser.values.get(ci).copied().flatten() else {
                        continue;
                    };
                    let val = if chart.grouping == Grouping::PercentStacked {
                        if total_abs > 0.0 {
                            raw.abs() / total_abs
                        } else {
                            0.0
                        }
                    } else {
                        raw
                    };
                    let (x0, x1) = if val >= 0.0 {
                        let a = px + map_val(pos_acc) * pw;
                        pos_acc += val;
                        let b = px + map_val(pos_acc) * pw;
                        (a, b)
                    } else {
                        let a = px + map_val(neg_acc) * pw;
                        neg_acc += val;
                        let b = px + map_val(neg_acc) * pw;
                        (b, a)
                    };
                    if x1 > x0 {
                        canvas.rect(page, [x0, by, x1 - x0, bar_h], ser.color, true)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn draw_line_series(
    canvas: &mut Canvas<'_>,
    page: usize,
    [px, py, pw, ph]: [f64; 4],
    chart: &ParsedChart,
    map_val: &impl Fn(f64) -> f64,
) -> Result<()> {
    let n_cat = chart.categories.len().max(1);
    let slot_w = pw / n_cat as f64;
    let mut acc = vec![0.0_f64; n_cat];
    let totals: Vec<f64> = (0..n_cat)
        .map(|ci| {
            chart
                .series
                .iter()
                .filter_map(|s| s.values.get(ci).copied().flatten())
                .map(f64::abs)
                .sum()
        })
        .collect();

    for ser in &chart.series {
        let mut prev: Option<[f64; 2]> = None;
        for ci in 0..n_cat {
            let Some(raw) = ser.values.get(ci).copied().flatten() else {
                prev = None;
                continue;
            };
            let v = match chart.grouping {
                Grouping::Standard => raw,
                Grouping::Stacked => {
                    acc[ci] += raw;
                    acc[ci]
                }
                Grouping::PercentStacked => {
                    acc[ci] += if totals[ci] > 0.0 {
                        raw.abs() / totals[ci]
                    } else {
                        0.0
                    };
                    acc[ci]
                }
            };
            let pt = [px + (ci as f64 + 0.5) * slot_w, py + map_val(v) * ph];
            if let Some(p0) = prev {
                canvas.line(page, p0, pt, 1.75, ser.color)?;
            }
            if ser.show_markers || chart.series.len() <= 4 {
                canvas.rect(page, [pt[0] - 2.0, pt[1] - 2.0, 4.0, 4.0], ser.color, true)?;
            }
            if chart.show_values {
                let lbl = format_tick(raw, chart.val_fmt.as_deref(), false);
                let font = canvas.catalog.resolve(None, false, false, &lbl)?;
                canvas.text(page, font, 6.5, [pt[0] - 6.0, pt[1] + 4.0], BLACK, &lbl)?;
            }
            prev = Some(pt);
        }
    }
    Ok(())
}

fn draw_vertical_legend(
    canvas: &mut Canvas<'_>,
    page: usize,
    x: f64,
    top: f64,
    _w: f64,
    size: f64,
    series: &[SeriesData],
) -> Result<()> {
    let mut y = top - size;
    for ser in series {
        canvas.rect(page, [x, y + 1.0, 6.0, 6.0], ser.color, true)?;
        let font = canvas.catalog.resolve(None, false, false, &ser.name)?;
        canvas.text(page, font, size, [x + 9.0, y], BLACK, &ser.name)?;
        y -= size + 4.0;
    }
    Ok(())
}

fn draw_horizontal_legend(
    canvas: &mut Canvas<'_>,
    page: usize,
    x: f64,
    y: f64,
    avail_w: f64,
    size: f64,
    series: &[SeriesData],
) -> Result<()> {
    let mut cx = x;
    for ser in series {
        let font = canvas.catalog.resolve(None, false, false, &ser.name)?;
        let tw = canvas.catalog.width(font, &ser.name, size)?;
        if cx + 10.0 + tw > x + avail_w && cx > x {
            break;
        }
        canvas.rect(page, [cx, y + 1.0, 6.0, 6.0], ser.color, true)?;
        canvas.text(page, font, size, [cx + 9.0, y], BLACK, &ser.name)?;
        cx += 16.0 + tw;
    }
    Ok(())
}
