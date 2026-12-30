//! Measurement data (ISO 32000-2 §12.9): viewports that tie a region of
//! a page to real-world units, either by a scale (a plan drawn at 1:100)
//! or by geographic coordinates (a map), and point data such as a GPS
//! track. This module reads and writes the data; it measures nothing and
//! projects nothing.

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::number;
use crate::pdf20::require_pdf20;
use crate::text::{decode_text, text_object_for};

/// Most viewports on one page.
pub const VIEWPORTS_MAX: usize = 4_096;
/// Most number formats in one list, and most points in one list.
pub const MEASURE_ITEMS_MAX: usize = 1 << 16;

/// How the last unit of a number format shows what is left over (`/F`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Remainder {
    /// As a decimal, to the stated precision.
    #[default]
    Decimal,
    /// As a fraction with the stated denominator.
    Fraction,
    /// Rounded to a whole unit.
    Round,
    /// Cut to a whole unit.
    Truncate,
}

/// One unit of a measurement (a number format dictionary). A list of
/// them describes a compound unit: feet, then inches.
#[derive(Clone, Debug, PartialEq)]
pub struct NumberFormat {
    /// The unit's label, such as `m` or `ft`.
    pub unit: String,
    /// What to multiply the previous unit (or, for the first, the
    /// measured value) by to get this unit.
    pub factor: f64,
    /// How what is left over is shown.
    pub remainder: Remainder,
    /// Precision: a power of ten for decimals, the denominator for
    /// fractions.
    pub precision: Option<i64>,
}

impl NumberFormat {
    /// A decimal unit with a conversion factor.
    #[must_use]
    pub fn new(unit: impl Into<String>, factor: f64) -> Self {
        Self {
            unit: unit.into(),
            factor,
            remainder: Remainder::Decimal,
            precision: None,
        }
    }
}

/// A scale: so many real units per page unit (`/Subtype /RL`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rectilinear {
    /// The scale as text for the user, such as `1 in = 4 ft`.
    pub scale_ratio: String,
    /// Units for a change along x (and along y, when [`Self::y`] is
    /// empty).
    pub x: Vec<NumberFormat>,
    /// Units for a change along y, when it differs from x.
    pub y: Vec<NumberFormat>,
    /// Units for a distance in any direction.
    pub distance: Vec<NumberFormat>,
    /// Units for an area.
    pub area: Vec<NumberFormat>,
    /// Units for an angle.
    pub angle: Vec<NumberFormat>,
    /// Units for a slope.
    pub slope: Vec<NumberFormat>,
    /// The origin of the measured coordinates, in page units.
    pub origin: Option<[f64; 2]>,
    /// The factor that turns y units into x units.
    pub y_to_x: Option<f64>,
}

/// A coordinate reference system: by its EPSG number, as well-known
/// text, or both.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoordinateSystem {
    /// A projected system (`PROJCS`); otherwise geographic (`GEOGCS`).
    pub projected: bool,
    /// The EPSG number, such as 4326 for WGS 84.
    pub epsg: Option<i64>,
    /// The definition as well-known text.
    pub wkt: Option<String>,
}

/// Geographic coordinates for a region of a page (`/Subtype /GEO`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geospatial {
    /// The system the map is in.
    pub coordinate_system: CoordinateSystem,
    /// The system positions are shown to the user in, when it differs.
    pub display_system: Option<CoordinateSystem>,
    /// The outline inside which the coordinates hold, as points of the
    /// unit square over the viewport. Empty means the whole viewport.
    pub bounds: Vec<[f64; 2]>,
    /// Geographic points, each latitude then longitude in degrees.
    pub geo_points: Vec<[f64; 2]>,
    /// The same points in the unit square over the viewport, in the same
    /// order as [`Self::geo_points`].
    pub local_points: Vec<[f64; 2]>,
    /// Preferred display units: linear, area and angular, by name (`M`,
    /// `SQM`, `DEG` ...).
    pub display_units: Option<[String; 3]>,
    /// PDF 2.0: a 12-number matrix from the projected system to page
    /// units, for readers that project by themselves.
    pub projection_matrix: Option<[f64; 12]>,
}

/// What a viewport measures in.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Measure {
    /// A scale.
    Rectilinear(Rectilinear),
    /// Geographic coordinates (PDF 2.0).
    Geospatial(Geospatial),
}

/// Points with named values, such as a GPS track (PDF 2.0).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointData {
    /// What each value of a point is: `LAT`, `LON`, `ALT` or a name of
    /// the producer's own.
    pub names: Vec<String>,
    /// The points, each with one value per name. A value that is not a
    /// number is read as `None`.
    pub points: Vec<Vec<Option<f64>>>,
}

/// A region of a page with its measurement data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Viewport {
    /// The region, in page units: left, bottom, right, top.
    pub bbox: [f64; 4],
    /// A name for the user, if any.
    pub name: Option<String>,
    /// What the region measures in.
    pub measure: Option<Measure>,
    /// Point data that belongs to the region (PDF 2.0).
    pub point_data: Option<PointData>,
}

// ----- reading ---------------------------------------------------------------------

fn numbers(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<Vec<f64>> {
    document
        .dereference(dict.get(key).ok()?)
        .as_array()
        .ok()?
        .iter()
        .take(MEASURE_ITEMS_MAX * 2)
        .map(|value| {
            document
                .dereference(value)
                .as_f64()
                .ok()
                .filter(|v| v.is_finite())
        })
        .collect()
}

fn pairs(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Vec<[f64; 2]> {
    numbers(document, dict, key)
        .map(|flat| flat.as_chunks::<2>().0.to_vec())
        .unwrap_or_default()
}

fn text_of(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    dict.get(key)
        .map(|value| document.dereference(value))
        .and_then(Object::as_str)
        .ok()
        .map(decode_text)
}

fn formats(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Vec<NumberFormat> {
    let Ok(list) = dict
        .get(key)
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
    else {
        return Vec::new();
    };
    list.iter()
        .take(MEASURE_ITEMS_MAX)
        .filter_map(|entry| {
            let entry = document.dereference(entry).as_dict().ok()?;
            Some(NumberFormat {
                unit: text_of(document, entry, b"U")?,
                factor: entry.get(b"C").and_then(Object::as_f64).ok()?,
                remainder: match entry.get(b"F").and_then(Object::as_name) {
                    Ok(b"F") => Remainder::Fraction,
                    Ok(b"R") => Remainder::Round,
                    Ok(b"T") => Remainder::Truncate,
                    _ => Remainder::Decimal,
                },
                precision: entry.get(b"D").and_then(Object::as_i64).ok(),
            })
        })
        .collect()
}

fn coordinate_system(document: &Document<'_>, value: &Object<'_>) -> Option<CoordinateSystem> {
    let dict = document.dereference(value).as_dict().ok()?;
    Some(CoordinateSystem {
        projected: dict.has_type(b"PROJCS"),
        epsg: dict.get(b"EPSG").and_then(Object::as_i64).ok(),
        wkt: text_of(document, dict, b"WKT"),
    })
}

/// Reads a measure dictionary: the `/Measure` of a viewport or of an
/// image, or the `/GEO` of a 3D annotation. `None` when `value` is not
/// one.
#[must_use]
pub fn read_measure(document: &Document<'_>, value: &Object<'_>) -> Option<Measure> {
    let dict = document.dereference(value).as_dict().ok()?;
    if dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"GEO".as_slice()) {
        let display_units = dict
            .get(b"PDU")
            .map(|value| document.dereference(value))
            .and_then(Object::as_array)
            .ok()
            .and_then(|units| {
                let name = |index: usize| {
                    units
                        .get(index)
                        .and_then(|unit| unit.as_name().ok())
                        .map(|unit| String::from_utf8_lossy(unit).into_owned())
                };
                Some([name(0)?, name(1)?, name(2)?])
            });
        let projection_matrix =
            numbers(document, dict, b"PCSM").and_then(|matrix| <[f64; 12]>::try_from(matrix).ok());
        return Some(Measure::Geospatial(Geospatial {
            coordinate_system: dict
                .get(b"GCS")
                .ok()
                .and_then(|gcs| coordinate_system(document, gcs))
                .unwrap_or_default(),
            display_system: dict
                .get(b"DCS")
                .ok()
                .and_then(|dcs| coordinate_system(document, dcs)),
            bounds: pairs(document, dict, b"Bounds"),
            geo_points: pairs(document, dict, b"GPTS"),
            local_points: pairs(document, dict, b"LPTS"),
            display_units,
            projection_matrix,
        }));
    }
    let origin = numbers(document, dict, b"O").and_then(|o| <[f64; 2]>::try_from(o).ok());
    Some(Measure::Rectilinear(Rectilinear {
        scale_ratio: text_of(document, dict, b"R").unwrap_or_default(),
        x: formats(document, dict, b"X"),
        y: formats(document, dict, b"Y"),
        distance: formats(document, dict, b"D"),
        area: formats(document, dict, b"A"),
        angle: formats(document, dict, b"T"),
        slope: formats(document, dict, b"S"),
        origin,
        y_to_x: dict.get(b"CYX").and_then(Object::as_f64).ok(),
    }))
}

fn read_point_data(document: &Document<'_>, value: &Object<'_>) -> Option<PointData> {
    let dict = document.dereference(value).as_dict().ok()?;
    let names: Vec<String> = document
        .dereference(dict.get(b"Names").ok()?)
        .as_array()
        .ok()?
        .iter()
        .take(64)
        .filter_map(|name| name.as_name().ok())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    let points = document
        .dereference(dict.get(b"XPTS").ok()?)
        .as_array()
        .ok()?
        .iter()
        .take(MEASURE_ITEMS_MAX)
        .filter_map(|point| document.dereference(point).as_array().ok())
        .map(|point| {
            (0..names.len())
                .map(|index| {
                    point
                        .get(index)
                        .and_then(|value| document.dereference(value).as_f64().ok())
                        .filter(|value| value.is_finite())
                })
                .collect()
        })
        .collect();
    Some(PointData { names, points })
}

fn page_id(document: &Document<'_>, page: usize) -> OpsResult<ObjectId> {
    document
        .page_ids()
        .get(page)
        .copied()
        .ok_or_else(|| invalid(format!("page {} is out of range", page + 1)))
}

/// The viewports of `page` (0-based), in order. A viewport without a
/// usable rectangle is skipped.
///
/// # Errors
/// [`OpsError::Invalid`] when the page does not exist.
pub fn read_viewports(document: &Document<'_>, page: usize) -> OpsResult<Vec<Viewport>> {
    let id = page_id(document, page)?;
    let Ok(list) = document
        .get_dictionary(id)
        .and_then(|page| page.get(b"VP"))
        .map(|value| document.dereference(value))
        .and_then(Object::as_array)
    else {
        return Ok(Vec::new());
    };
    Ok(list
        .iter()
        .take(VIEWPORTS_MAX)
        .filter_map(|entry| {
            let dict = document.dereference(entry).as_dict().ok()?;
            let bbox = <[f64; 4]>::try_from(numbers(document, dict, b"BBox")?).ok()?;
            Some(Viewport {
                bbox,
                name: text_of(document, dict, b"Name"),
                measure: dict
                    .get(b"Measure")
                    .ok()
                    .and_then(|measure| read_measure(document, measure)),
                point_data: dict
                    .get(b"PtData")
                    .ok()
                    .and_then(|data| read_point_data(document, data)),
            })
        })
        .collect())
}

// ----- writing ---------------------------------------------------------------------

fn finite(values: &[f64]) -> bool {
    values.iter().all(|value| value.is_finite())
}

fn format_list(document: &Document<'_>, list: &[NumberFormat]) -> OpsResult<Object<'static>> {
    if list.len() > MEASURE_ITEMS_MAX {
        return Err(OpsError::Limit("number formats"));
    }
    let mut out = Vec::with_capacity(list.len());
    for format in list {
        if !format.factor.is_finite() || format.factor == 0.0 {
            return Err(invalid(
                "a unit's conversion factor must be a number other than 0",
            ));
        }
        if format.precision.is_some_and(|precision| precision <= 0) {
            return Err(invalid("a unit's precision must be positive"));
        }
        let mut entry = Dictionary::with_capacity(5);
        entry.set("Type", Object::name("NumberFormat"));
        entry.set("U", text_object_for(document, &format.unit));
        entry.set("C", Object::Real(format.factor));
        if format.remainder != Remainder::Decimal {
            entry.set(
                "F",
                Object::name(match format.remainder {
                    Remainder::Decimal => "D",
                    Remainder::Fraction => "F",
                    Remainder::Round => "R",
                    Remainder::Truncate => "T",
                }),
            );
        }
        if let Some(precision) = format.precision {
            entry.set("D", precision);
        }
        out.push(Object::Dictionary(entry));
    }
    Ok(Object::Array(out))
}

fn flat(points: &[[f64; 2]]) -> Object<'static> {
    Object::Array(points.iter().flatten().map(|&v| Object::Real(v)).collect())
}

fn system_dictionary(system: &CoordinateSystem) -> OpsResult<Dictionary<'static>> {
    if system.epsg.is_none() && system.wkt.is_none() {
        return Err(invalid(
            "a coordinate system needs an EPSG number or well-known text",
        ));
    }
    let mut dict = Dictionary::with_capacity(3);
    dict.set(
        "Type",
        Object::name(if system.projected { "PROJCS" } else { "GEOGCS" }),
    );
    if let Some(epsg) = system.epsg {
        dict.set("EPSG", epsg);
    }
    if let Some(wkt) = &system.wkt {
        if !wkt.is_ascii() {
            return Err(invalid("well-known text must be ASCII"));
        }
        dict.set("WKT", Object::string_literal(wkt.as_bytes()));
    }
    Ok(dict)
}

/// Builds a measure dictionary, for a viewport, an image's `/Measure` or
/// a 3D annotation's `/GEO`.
///
/// # Errors
/// [`OpsError::Invalid`] for a scale without x, distance or area units,
/// a conversion factor of 0, a coordinate system with neither an EPSG
/// number nor text, point lists of different lengths or with fewer than
/// two points, and numbers that are not finite; [`OpsError::Limit`]
/// above [`MEASURE_ITEMS_MAX`].
pub fn measure_dictionary(
    document: &Document<'_>,
    measure: &Measure,
) -> OpsResult<Dictionary<'static>> {
    let mut dict = Dictionary::with_capacity(10);
    dict.set("Type", Object::name("Measure"));
    match measure {
        Measure::Rectilinear(scale) => {
            if scale.x.is_empty() || scale.distance.is_empty() || scale.area.is_empty() {
                return Err(invalid("a scale needs units for x, distance and area"));
            }
            dict.set("Subtype", Object::name("RL"));
            dict.set("R", text_object_for(document, &scale.scale_ratio));
            for (key, list) in [
                ("X", &scale.x),
                ("Y", &scale.y),
                ("D", &scale.distance),
                ("A", &scale.area),
                ("T", &scale.angle),
                ("S", &scale.slope),
            ] {
                if !list.is_empty() {
                    dict.set(key, format_list(document, list)?);
                }
            }
            if let Some(origin) = scale.origin {
                if !finite(&origin) {
                    return Err(invalid("the origin is not a number"));
                }
                dict.set("O", flat(&[origin]));
            }
            if let Some(factor) = scale.y_to_x {
                if !factor.is_finite() || factor == 0.0 {
                    return Err(invalid("the y to x factor must be a number other than 0"));
                }
                dict.set("CYX", Object::Real(factor));
            }
        }
        Measure::Geospatial(geo) => {
            if geo.geo_points.len() != geo.local_points.len() || geo.geo_points.len() < 2 {
                return Err(invalid(
                    "a map needs the same number of geographic and local points, at least two",
                ));
            }
            let lists = [&geo.geo_points, &geo.local_points, &geo.bounds];
            if lists.iter().any(|list| list.len() > MEASURE_ITEMS_MAX) {
                return Err(OpsError::Limit("measurement points"));
            }
            if lists
                .iter()
                .any(|list| list.iter().any(|point| !finite(point)))
            {
                return Err(invalid("a point is not a number"));
            }
            dict.set("Subtype", Object::name("GEO"));
            dict.set("GCS", system_dictionary(&geo.coordinate_system)?);
            if let Some(display) = &geo.display_system {
                dict.set("DCS", system_dictionary(display)?);
            }
            if !geo.bounds.is_empty() {
                dict.set("Bounds", flat(&geo.bounds));
            }
            dict.set("GPTS", flat(&geo.geo_points));
            dict.set("LPTS", flat(&geo.local_points));
            if let Some(units) = &geo.display_units {
                if units
                    .iter()
                    .any(|unit| unit.is_empty() || !unit.bytes().all(|b| b.is_ascii_alphanumeric()))
                {
                    return Err(invalid("a display unit is a plain name such as M or SQM"));
                }
                dict.set(
                    "PDU",
                    Object::Array(units.iter().map(|u| Object::name(u.as_bytes())).collect()),
                );
            }
            if let Some(matrix) = geo.projection_matrix {
                if !finite(&matrix) {
                    return Err(invalid("the projection matrix is not a number"));
                }
                dict.set(
                    "PCSM",
                    Object::Array(matrix.iter().map(|&v| Object::Real(v)).collect()),
                );
            }
        }
    }
    Ok(dict)
}

fn point_data_dictionary(data: &PointData) -> OpsResult<Dictionary<'static>> {
    if data.names.is_empty() || data.names.len() > 64 {
        return Err(invalid("point data needs between 1 and 64 names"));
    }
    if data.points.len() > MEASURE_ITEMS_MAX {
        return Err(OpsError::Limit("measurement points"));
    }
    if data.names.iter().any(|name| {
        name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }) {
        return Err(invalid("a point data name is a plain name such as LAT"));
    }
    let mut points = Vec::with_capacity(data.points.len());
    for point in &data.points {
        if point.len() != data.names.len() {
            return Err(invalid("every point needs one value per name"));
        }
        let values = point
            .iter()
            .map(|value| match value {
                Some(value) if value.is_finite() => Ok(Object::Real(*value)),
                Some(_) => Err(invalid("a point value is not a number")),
                None => Ok(Object::Null),
            })
            .collect::<OpsResult<Vec<_>>>()?;
        points.push(Object::Array(values));
    }
    let mut dict = Dictionary::with_capacity(4);
    dict.set("Type", Object::name("PtData"));
    dict.set("Subtype", Object::name("Cloud"));
    dict.set(
        "Names",
        Object::Array(
            data.names
                .iter()
                .map(|n| Object::name(n.as_bytes()))
                .collect(),
        ),
    );
    dict.set("XPTS", Object::Array(points));
    Ok(dict)
}

/// Stores `viewports` as the viewports of `page` (0-based), replacing
/// earlier ones. An empty list removes them.
///
/// # Errors
/// [`OpsError::Invalid`] when the page does not exist, a rectangle is
/// empty or not finite, or a measure is malformed (see
/// [`measure_dictionary`]); [`OpsError::Unsupported`] when geographic
/// coordinates or point data are given and the document is not PDF 2.0;
/// [`OpsError::Limit`] above [`VIEWPORTS_MAX`].
pub fn write_viewports(
    document: &mut Document<'_>,
    page: usize,
    viewports: &[Viewport],
) -> OpsResult<()> {
    let id = page_id(document, page)?;
    if viewports.len() > VIEWPORTS_MAX {
        return Err(OpsError::Limit("viewports"));
    }
    let mut list = Vec::with_capacity(viewports.len());
    for viewport in viewports {
        let [left, bottom, right, top] = viewport.bbox;
        if !finite(&viewport.bbox) || right <= left || top <= bottom {
            return Err(invalid("a viewport's rectangle is empty or not a number"));
        }
        if viewport.point_data.is_some() || matches!(viewport.measure, Some(Measure::Geospatial(_)))
        {
            require_pdf20(document)?;
        }
        let mut dict = Dictionary::with_capacity(5);
        dict.set("Type", Object::name("Viewport"));
        dict.set(
            "BBox",
            Object::Array(viewport.bbox.iter().map(|&v| number(v)).collect()),
        );
        if let Some(name) = &viewport.name {
            dict.set("Name", text_object_for(document, name));
        }
        if let Some(measure) = &viewport.measure {
            dict.set("Measure", measure_dictionary(document, measure)?);
        }
        if let Some(data) = &viewport.point_data {
            dict.set("PtData", point_data_dictionary(data)?);
        }
        list.push(Object::Dictionary(dict));
    }
    let page = document
        .get_dictionary_mut(id)
        .map_err(|_| invalid("the page is not a dictionary"))?;
    if list.is_empty() {
        page.remove(b"VP");
    } else {
        page.set("VP", Object::Array(list));
    }
    Ok(())
}
