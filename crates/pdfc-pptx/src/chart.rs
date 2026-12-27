//! Charts (ECMA-376 Part 1, 21.2 `DrawingML` Charts) with their data
//! embedded as a `SpreadsheetML` workbook (Part 1, 18), so the chart can be
//! edited later.

use crate::PptxError;
use crate::color::{Color, write_color};
use crate::rels::DrawCtx;
use crate::shape::{Transform, write_cnvpr, write_xfrm};
use crate::units::Rect;
use crate::xml::{DECLARATION, NS_A, NS_C, NS_R, Xml};

/// The type of chart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChartKind {
    /// Vertical bars.
    #[default]
    Column,
    /// Horizontal bars.
    Bar,
    /// Lines.
    Line,
    /// Filled areas.
    Area,
    /// Pie (first series only).
    Pie,
    /// Doughnut (first series only).
    Doughnut,
    /// X/Y scatter; [`Chart::x_values`] holds the X values.
    Scatter,
}

/// How series combine in bar, column, line and area charts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Grouping {
    /// Side by side (bars) or independent (lines, areas).
    #[default]
    Standard,
    /// Stacked on each other.
    Stacked,
    /// Stacked to 100 %.
    PercentStacked,
}

/// Where the legend sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LegendPosition {
    /// Right of the plot.
    #[default]
    Right,
    /// Left of the plot.
    Left,
    /// Above the plot.
    Top,
    /// Below the plot.
    Bottom,
}

impl LegendPosition {
    fn as_str(self) -> &'static str {
        match self {
            Self::Right => "r",
            Self::Left => "l",
            Self::Top => "t",
            Self::Bottom => "b",
        }
    }
}

/// One data series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    /// Name shown in the legend.
    pub name: String,
    /// One value per category (Y values for scatter charts); NaN leaves a gap.
    pub values: Vec<f64>,
    /// Colour of the series.
    pub color: Option<Color>,
}

impl Series {
    /// A series.
    #[must_use]
    pub fn new(name: impl Into<String>, values: Vec<f64>) -> Self {
        Self {
            name: name.into(),
            values,
            color: None,
        }
    }

    /// Sets the colour.
    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }
}

/// A chart.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent display switches, as in the format"
)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chart {
    /// Type.
    pub kind: ChartKind,
    /// Position and size.
    pub rect: Rect,
    /// Category labels (not used by scatter charts).
    pub categories: Vec<String>,
    /// X values of a scatter chart.
    pub x_values: Vec<f64>,
    /// The series.
    pub series: Vec<Series>,
    /// Stacking of bar, column, line and area charts.
    pub grouping: Grouping,
    /// Title above the chart.
    pub title: Option<String>,
    /// Legend position; no legend when unset.
    pub legend: Option<LegendPosition>,
    /// Show each value as a data label.
    pub show_values: bool,
    /// Show percentages on pie and doughnut slices.
    pub show_percent: bool,
    /// Colours of pie and doughnut slices, in order.
    pub point_colors: Vec<Color>,
    /// Hole size of a doughnut in percent (10 to 90; 50 when unset).
    pub hole_size_pct: Option<u8>,
    /// Draw markers on line and scatter charts.
    pub markers: bool,
    /// Smooth lines.
    pub smooth: bool,
    /// Title of the category (or X) axis.
    pub category_axis_title: Option<String>,
    /// Title of the value (or Y) axis.
    pub value_axis_title: Option<String>,
    /// Lower end of the value axis.
    pub value_min: Option<f64>,
    /// Upper end of the value axis.
    pub value_max: Option<f64>,
    /// Number format of values, such as `0.0%`.
    pub number_format: Option<String>,
    /// Name shown in the selection pane.
    pub name: Option<String>,
}

impl Chart {
    /// A chart of `kind` at `rect`.
    #[must_use]
    pub fn new(kind: ChartKind, rect: Rect) -> Self {
        Self {
            kind,
            rect,
            legend: Some(LegendPosition::Right),
            ..Self::default()
        }
    }

    /// Sets the category labels.
    #[must_use]
    pub fn categories<S: Into<String>>(mut self, labels: impl IntoIterator<Item = S>) -> Self {
        self.categories = labels.into_iter().map(Into::into).collect();
        self
    }

    /// Adds a series.
    #[must_use]
    pub fn series(mut self, series: Series) -> Self {
        self.series.push(series);
        self
    }

    /// Sets the title.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Number of data points per series.
    pub(crate) fn point_count(&self) -> usize {
        if self.kind == ChartKind::Scatter {
            self.x_values.len()
        } else {
            self.categories.len()
        }
    }

    /// Checks that the data is consistent and within `max_points`.
    pub(crate) fn validate(&self, max_points: usize) -> Result<(), PptxError> {
        let n = self.point_count();
        if self.series.is_empty() {
            return Err(PptxError::InvalidChart("a chart needs at least one series"));
        }
        if self.series.iter().any(|s| s.values.len() > n) {
            return Err(PptxError::InvalidChart(
                "a series has more values than categories",
            ));
        }
        let total = n.saturating_mul(self.series.len() + 1);
        if total > max_points {
            return Err(PptxError::LimitExceeded {
                what: "chart data points",
                limit: max_points as u64,
            });
        }
        Ok(())
    }

    fn series_shown(&self) -> &[Series] {
        match self.kind {
            ChartKind::Pie | ChartKind::Doughnut => &self.series[..self.series.len().min(1)],
            _ => &self.series,
        }
    }
}

/// Axis ids; any distinct unsigned values work.
const AXIS_X: i64 = 500_000_001;
const AXIS_Y: i64 = 500_000_002;

/// Spreadsheet column name (A, B, ..., Z, AA, ...) of a 0-based index.
fn column_name(index: usize) -> String {
    let mut n = index + 1;
    let mut out = Vec::new();
    // Each pass divides by 26.
    while n > 0 {
        let rem = (n - 1) % 26;
        out.push(b'A' + rem as u8);
        n = (n - 1) / 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// A1-style range of rows `2..=n+1` of column `col`.
fn data_range(col: usize, n: usize) -> String {
    let c = column_name(col);
    format!("Sheet1!${c}$2:${c}${}", n.max(1) + 1)
}

/// Writes the graphic frame that places chart `number` on a slide.
pub(crate) fn write_chart_frame(
    x: &mut Xml,
    chart: &Chart,
    rel_id: u32,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let frame = chart
        .rect
        .resolve(ctx.slide_width_emu, ctx.slide_height_emu);
    let id = ctx.shape_id();
    x.raw("<p:graphicFrame><p:nvGraphicFramePr>");
    write_cnvpr(x, id, chart.name.as_deref(), "Chart", None, None, ctx)?;
    x.raw("<p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>");
    write_xfrm(x, "p:xfrm", frame, Transform::default());
    x.raw("<a:graphic><a:graphicData uri=\"");
    x.raw(NS_C);
    x.raw("\"><c:chart xmlns:c=\"");
    x.raw(NS_C);
    x.raw("\" xmlns:r=\"");
    x.raw(NS_R);
    x.raw("\"");
    crate::rels::write_rid(x, "r:id", rel_id);
    x.raw("/></a:graphicData></a:graphic></p:graphicFrame>");
    Ok(())
}

/// The chart part; its relationship `rId1` is the embedded workbook.
pub(crate) fn chart_xml(chart: &Chart) -> String {
    let n = chart.point_count();
    let mut x = Xml::with_capacity(2048 + n * chart.series.len() * 64);
    x.raw(DECLARATION);
    x.raw("<c:chartSpace xmlns:c=\"");
    x.raw(NS_C);
    x.raw("\" xmlns:a=\"");
    x.raw(NS_A);
    x.raw("\" xmlns:r=\"");
    x.raw(NS_R);
    x.raw("\"><c:date1904 val=\"0\"/><c:roundedCorners val=\"0\"/><c:chart>");
    match &chart.title {
        Some(t) => {
            write_title(&mut x, t);
            x.raw("<c:autoTitleDeleted val=\"0\"/>");
        }
        None => x.raw("<c:autoTitleDeleted val=\"1\"/>"),
    }
    x.raw("<c:plotArea><c:layout/>");
    write_plot(&mut x, chart);
    write_axes(&mut x, chart);
    x.raw("</c:plotArea>");
    if let Some(pos) = chart.legend {
        x.raw("<c:legend>");
        x.val("c:legendPos", pos.as_str());
        x.raw("<c:overlay val=\"0\"/></c:legend>");
    }
    x.raw("<c:plotVisOnly val=\"1\"/><c:dispBlanksAs val=\"gap\"/></c:chart>");
    x.raw(
        "<c:externalData r:id=\"rId1\"><c:autoUpdate val=\"0\"/></c:externalData></c:chartSpace>",
    );
    x.finish()
}

fn write_rich(x: &mut Xml, text: &str) {
    x.raw("<c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>");
    x.text(text);
    x.raw("</a:t></a:r></a:p></c:rich></c:tx>");
}

fn write_title(x: &mut Xml, text: &str) {
    x.raw("<c:title>");
    write_rich(x, text);
    x.raw("<c:overlay val=\"0\"/></c:title>");
}

/// The chart-type element with its series.
fn write_plot(x: &mut Xml, chart: &Chart) {
    let grouping = match chart.grouping {
        Grouping::Standard => "standard",
        Grouping::Stacked => "stacked",
        Grouping::PercentStacked => "percentStacked",
    };
    let (tag, pie_like) = match chart.kind {
        ChartKind::Column | ChartKind::Bar => ("c:barChart", false),
        ChartKind::Line => ("c:lineChart", false),
        ChartKind::Area => ("c:areaChart", false),
        ChartKind::Pie => ("c:pieChart", true),
        ChartKind::Doughnut => ("c:doughnutChart", true),
        ChartKind::Scatter => ("c:scatterChart", false),
    };
    x.raw("<");
    x.raw(tag);
    x.raw(">");
    match chart.kind {
        ChartKind::Column | ChartKind::Bar => {
            x.val(
                "c:barDir",
                if chart.kind == ChartKind::Bar {
                    "bar"
                } else {
                    "col"
                },
            );
            let g = if chart.grouping == Grouping::Standard {
                "clustered"
            } else {
                grouping
            };
            x.val("c:grouping", g);
        }
        ChartKind::Line | ChartKind::Area => x.val("c:grouping", grouping),
        ChartKind::Scatter => {
            x.val(
                "c:scatterStyle",
                if chart.markers { "lineMarker" } else { "line" },
            );
        }
        ChartKind::Pie | ChartKind::Doughnut => {}
    }
    x.raw(if pie_like {
        "<c:varyColors val=\"1\"/>"
    } else {
        "<c:varyColors val=\"0\"/>"
    });
    for (i, s) in chart.series_shown().iter().enumerate() {
        write_series(x, chart, s, i);
    }
    write_data_labels(x, chart);
    match chart.kind {
        ChartKind::Column | ChartKind::Bar => {
            x.raw("<c:gapWidth val=\"150\"/>");
            if chart.grouping != Grouping::Standard {
                x.raw("<c:overlap val=\"100\"/>");
            }
        }
        ChartKind::Line => x.raw(if chart.markers {
            "<c:marker val=\"1\"/>"
        } else {
            "<c:marker val=\"0\"/>"
        }),
        ChartKind::Pie => x.raw("<c:firstSliceAng val=\"0\"/>"),
        ChartKind::Doughnut => {
            x.raw("<c:firstSliceAng val=\"0\"/>");
            x.val_int(
                "c:holeSize",
                i64::from(chart.hole_size_pct.unwrap_or(50).clamp(10, 90)),
            );
        }
        ChartKind::Area | ChartKind::Scatter => {}
    }
    if !pie_like {
        x.val_int("c:axId", AXIS_X);
        x.val_int("c:axId", AXIS_Y);
    }
    x.raw("</");
    x.raw(tag);
    x.raw(">");
}

fn write_data_labels(x: &mut Xml, chart: &Chart) {
    if !chart.show_values && !chart.show_percent {
        return;
    }
    let flag = |b: bool| if b { "1" } else { "0" };
    let pie_like = matches!(chart.kind, ChartKind::Pie | ChartKind::Doughnut);
    x.raw("<c:dLbls>");
    if let Some(f) = &chart.number_format {
        x.raw("<c:numFmt");
        x.attr("formatCode", f);
        x.raw(" sourceLinked=\"0\"/>");
    }
    x.raw("<c:showLegendKey val=\"0\"/>");
    x.val("c:showVal", flag(chart.show_values));
    x.raw("<c:showCatName val=\"0\"/><c:showSerName val=\"0\"/>");
    x.val("c:showPercent", flag(chart.show_percent && pie_like));
    x.raw("<c:showBubbleSize val=\"0\"/></c:dLbls>");
}

fn write_series(x: &mut Xml, chart: &Chart, s: &Series, index: usize) {
    let n = chart.point_count();
    x.raw("<c:ser>");
    x.val_int("c:idx", index as i64);
    x.val_int("c:order", index as i64);
    x.raw("<c:tx><c:strRef><c:f>Sheet1!$");
    x.raw(&column_name(index + 1));
    x.raw("$1</c:f><c:strCache><c:ptCount val=\"1\"/><c:pt idx=\"0\"><c:v>");
    x.text(&s.name);
    x.raw("</c:v></c:pt></c:strCache></c:strRef></c:tx>");
    write_series_shape(x, chart, s.color);
    match chart.kind {
        ChartKind::Column | ChartKind::Bar => x.raw("<c:invertIfNegative val=\"0\"/>"),
        ChartKind::Line | ChartKind::Scatter if !chart.markers => {
            x.raw("<c:marker><c:symbol val=\"none\"/></c:marker>");
        }
        ChartKind::Pie | ChartKind::Doughnut => write_point_colors(x, chart),
        _ => {}
    }
    if chart.kind == ChartKind::Scatter {
        x.raw("<c:xVal>");
        write_num_ref(x, &data_range(0, n), &chart.x_values, n, None);
        x.raw("</c:xVal><c:yVal>");
        write_num_ref(
            x,
            &data_range(index + 1, n),
            &s.values,
            n,
            chart.number_format.as_deref(),
        );
        x.raw("</c:yVal>");
    } else {
        x.raw("<c:cat><c:strRef><c:f>");
        x.raw(&data_range(0, n));
        x.raw("</c:f><c:strCache>");
        x.val_int("c:ptCount", n as i64);
        for (i, label) in chart.categories.iter().enumerate() {
            x.raw("<c:pt");
            x.attr_int("idx", i as i64);
            x.raw("><c:v>");
            x.text(label);
            x.raw("</c:v></c:pt>");
        }
        x.raw("</c:strCache></c:strRef></c:cat><c:val>");
        write_num_ref(
            x,
            &data_range(index + 1, n),
            &s.values,
            n,
            chart.number_format.as_deref(),
        );
        x.raw("</c:val>");
    }
    if matches!(chart.kind, ChartKind::Line | ChartKind::Scatter) {
        x.raw(if chart.smooth {
            "<c:smooth val=\"1\"/>"
        } else {
            "<c:smooth val=\"0\"/>"
        });
    }
    x.raw("</c:ser>");
}

fn write_series_shape(x: &mut Xml, chart: &Chart, color: Option<Color>) {
    let Some(c) = color else { return };
    x.raw("<c:spPr>");
    let fill = |x: &mut Xml| {
        x.raw("<a:solidFill>");
        write_color(x, c, 0.0);
        x.raw("</a:solidFill>");
    };
    if matches!(chart.kind, ChartKind::Line | ChartKind::Scatter) {
        x.raw("<a:ln w=\"28575\">");
        fill(x);
        x.raw("</a:ln>");
    } else {
        fill(x);
    }
    x.raw("</c:spPr>");
}

fn write_point_colors(x: &mut Xml, chart: &Chart) {
    for (i, c) in chart
        .point_colors
        .iter()
        .take(chart.point_count())
        .enumerate()
    {
        x.raw("<c:dPt>");
        x.val_int("c:idx", i as i64);
        x.raw("<c:bubble3D val=\"0\"/><c:spPr><a:solidFill>");
        write_color(x, *c, 0.0);
        x.raw("</a:solidFill></c:spPr></c:dPt>");
    }
}

fn write_num_ref(x: &mut Xml, range: &str, values: &[f64], n: usize, format: Option<&str>) {
    x.raw("<c:numRef><c:f>");
    x.raw(range);
    x.raw("</c:f><c:numCache><c:formatCode>");
    x.text(format.unwrap_or("General"));
    x.raw("</c:formatCode>");
    x.val_int("c:ptCount", n as i64);
    for (i, v) in values.iter().enumerate().filter(|(_, v)| v.is_finite()) {
        x.raw("<c:pt");
        x.attr_int("idx", i as i64);
        x.raw("><c:v>");
        x.float(*v);
        x.raw("</c:v></c:pt>");
    }
    x.raw("</c:numCache></c:numRef>");
}

/// Writes the two axes of a non-pie chart.
fn write_axes(x: &mut Xml, chart: &Chart) {
    match chart.kind {
        ChartKind::Pie | ChartKind::Doughnut => {}
        ChartKind::Scatter => {
            write_value_axis(
                x,
                chart,
                AXIS_X,
                AXIS_Y,
                "b",
                chart.category_axis_title.as_deref(),
                false,
            );
            write_value_axis(
                x,
                chart,
                AXIS_Y,
                AXIS_X,
                "l",
                chart.value_axis_title.as_deref(),
                true,
            );
        }
        _ => {
            let horizontal = chart.kind == ChartKind::Bar;
            let (cat_pos, val_pos) = if horizontal { ("l", "b") } else { ("b", "l") };
            write_category_axis(x, chart, cat_pos);
            write_value_axis(
                x,
                chart,
                AXIS_Y,
                AXIS_X,
                val_pos,
                chart.value_axis_title.as_deref(),
                true,
            );
        }
    }
}

fn write_category_axis(x: &mut Xml, chart: &Chart, position: &str) {
    x.raw("<c:catAx>");
    x.val_int("c:axId", AXIS_X);
    x.raw("<c:scaling><c:orientation val=\"minMax\"/></c:scaling><c:delete val=\"0\"/>");
    x.val("c:axPos", position);
    if let Some(t) = &chart.category_axis_title {
        write_title(x, t);
    }
    x.raw("<c:majorTickMark val=\"out\"/><c:minorTickMark val=\"none\"/><c:tickLblPos val=\"nextTo\"/>");
    x.val_int("c:crossAx", AXIS_Y);
    x.raw("<c:crosses val=\"autoZero\"/><c:auto val=\"1\"/><c:lblAlgn val=\"ctr\"/><c:lblOffset val=\"100\"/><c:noMultiLvlLbl val=\"0\"/></c:catAx>");
}

fn write_value_axis(
    x: &mut Xml,
    chart: &Chart,
    id: i64,
    cross: i64,
    position: &str,
    title: Option<&str>,
    is_value: bool,
) {
    x.raw("<c:valAx>");
    x.val_int("c:axId", id);
    x.raw("<c:scaling><c:orientation val=\"minMax\"/>");
    if is_value {
        for (tag, v) in [("<c:max", chart.value_max), ("<c:min", chart.value_min)] {
            if let Some(v) = v.filter(|v| v.is_finite()) {
                x.raw(tag);
                x.raw(" val=\"");
                x.float(v);
                x.raw("\"/>");
            }
        }
    }
    x.raw("</c:scaling><c:delete val=\"0\"/>");
    x.val("c:axPos", position);
    if is_value {
        x.raw("<c:majorGridlines/>");
    }
    if let Some(t) = title {
        write_title(x, t);
    }
    x.raw("<c:numFmt");
    x.attr(
        "formatCode",
        chart
            .number_format
            .as_deref()
            .filter(|_| is_value)
            .unwrap_or("General"),
    );
    x.raw(" sourceLinked=\"1\"/><c:majorTickMark val=\"out\"/><c:minorTickMark val=\"none\"/><c:tickLblPos val=\"nextTo\"/>");
    x.val_int("c:crossAx", cross);
    x.raw("<c:crosses val=\"autoZero\"/>");
    let between = if chart.kind == ChartKind::Scatter {
        "midCat"
    } else {
        "between"
    };
    x.val("c:crossBetween", between);
    x.raw("</c:valAx>");
}

/// The embedded workbook holding the chart's data: categories (or X
/// values) in column A, one series per following column, names in row 1.
pub(crate) fn workbook(chart: &Chart) -> Result<Vec<u8>, PptxError> {
    use pdfc_zip::{FileOptions, ZipWriter};
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let options = FileOptions::default();
    let mut zip = ZipWriter::new();
    zip.add_file(
        "[Content_Types].xml",
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
            "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
            "<Default Extension=\"xml\" ContentType=\"application/xml\"/>",
            "<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>",
            "<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>",
            "</Types>"
        )
        .as_bytes(),
        &options,
    )?;
    let package_rels =
        crate::rels::simple_rels(&[(crate::rels::kind::OFFICE_DOCUMENT, "xl/workbook.xml")]);
    zip.add_file("_rels/.rels", package_rels.as_bytes(), &options)?;
    let book = format!(
        "{DECLARATION}<workbook xmlns=\"{MAIN}\" xmlns:r=\"{NS_R}\"><sheets><sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"
    );
    zip.add_file("xl/workbook.xml", book.as_bytes(), &options)?;
    let book_rels = crate::rels::simple_rels(&[(
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet",
        "worksheets/sheet1.xml",
    )]);
    zip.add_file("xl/_rels/workbook.xml.rels", book_rels.as_bytes(), &options)?;
    zip.add_file(
        "xl/worksheets/sheet1.xml",
        sheet_xml(chart).as_bytes(),
        &options,
    )?;
    Ok(zip.finish()?)
}

fn sheet_xml(chart: &Chart) -> String {
    let n = chart.point_count();
    let series = chart.series_shown();
    let mut x = Xml::document(512 + (n + 1) * (series.len() + 1) * 40);
    x.raw("<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData><row r=\"1\">");
    for (i, s) in series.iter().enumerate() {
        write_string_cell(&mut x, &column_name(i + 1), 1, &s.name);
    }
    x.raw("</row>");
    for row in 0..n {
        let r = row + 2;
        x.raw("<row");
        x.attr_int("r", r as i64);
        x.raw(">");
        if chart.kind == ChartKind::Scatter {
            write_number_cell(&mut x, "A", r, chart.x_values[row]);
        } else {
            write_string_cell(&mut x, "A", r, &chart.categories[row]);
        }
        for (i, s) in series.iter().enumerate() {
            if let Some(v) = s.values.get(row) {
                write_number_cell(&mut x, &column_name(i + 1), r, *v);
            }
        }
        x.raw("</row>");
    }
    x.raw("</sheetData></worksheet>");
    x.finish()
}

fn write_string_cell(x: &mut Xml, col: &str, row: usize, text: &str) {
    x.raw("<c r=\"");
    x.raw(col);
    x.int(row as i64);
    x.raw("\" t=\"inlineStr\"><is><t>");
    x.text(text);
    x.raw("</t></is></c>");
}

fn write_number_cell(x: &mut Xml, col: &str, row: usize, value: f64) {
    if !value.is_finite() {
        return;
    }
    x.raw("<c r=\"");
    x.raw(col);
    x.int(row as i64);
    x.raw("\"><v>");
    x.float(value);
    x.raw("</v></c>");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names() {
        assert_eq!(column_name(0), "A");
        assert_eq!(column_name(25), "Z");
        assert_eq!(column_name(26), "AA");
        assert_eq!(column_name(701), "ZZ");
        assert_eq!(column_name(702), "AAA");
    }
}
