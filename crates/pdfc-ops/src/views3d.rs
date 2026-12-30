//! The views of a 3D annotation (ISO 32000-2 §13.6): where the camera
//! stands, how the model is drawn and lit, where it is cut open, which of
//! its parts are shown, and the measurements that PDF 2.0 stores with a
//! view (§13.6.7.4). Also the action that sends a command to a rich media
//! annotation (§12.6.4.18).
//!
//! All of it is data for a reader that shows 3D; nothing here draws a
//! model or knows what is in one. [`crate::media::add_3d_annotation`]
//! makes the annotation, [`set_views`] gives it views.

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::error::{OpsError, OpsResult, invalid};
use crate::geom::number;
use crate::media::MEDIA_ITEMS_MAX;
use crate::pdf20::require_pdf20;
use crate::text::{decode_text, text_object_for};

/// A point or a direction in the model's coordinates.
pub type Vector = [f64; 3];
/// Red, green and blue, 0 to 1 each.
pub type Rgb = [f64; 3];

/// One view of a 3D model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// The name shown to the user.
    pub name: String,
    /// The name scripts use.
    pub internal_name: Option<String>,
    /// Where the camera stands; `None` for the model's own default.
    pub camera: Option<Camera>,
    /// The colour behind the model.
    pub background: Option<Rgb>,
    /// How surfaces and edges are drawn.
    pub render_mode: Option<RenderMode>,
    /// How the model is lit.
    pub lighting: Option<Lighting>,
    /// Planes that cut the model open.
    pub sections: Vec<CrossSection>,
    /// Parts of the model shown in a way of their own.
    pub nodes: Vec<Node>,
    /// Whether parts go back to how the model has them before `nodes`
    /// are applied.
    pub restore_nodes: bool,
    /// Measurements shown in the view (PDF 2.0).
    pub measurements: Vec<Measurement>,
}

/// Where the camera of a view stands and what it takes in.
#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    /// From the camera's coordinates to the model's, as 12 numbers: the
    /// camera's x, y and z axis (it looks along z), then its place.
    pub to_world: [f64; 12],
    /// How far in front of the camera the point is that it turns around.
    pub orbit: Option<f64>,
    /// How the model is put on the page.
    pub projection: Projection,
}

/// How a view is put on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    /// Far things look smaller.
    Perspective {
        /// The angle that the smaller side of the annotation takes in, in
        /// degrees, up to 180.
        angle: f64,
        /// What is nearer to the camera than this is not drawn; above 0.
        near: f64,
    },
    /// Far things keep their size: points on the page for each unit of
    /// the model.
    Orthographic(f64),
}

macro_rules! names {
    ($(#[$meta:meta])* $kind:ident { $($(#[$doc:meta])* $variant:ident => $name:literal,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $kind { $($(#[$doc])* $variant,)* }

        impl $kind {
            const ALL: &'static [(Self, &'static str)] = &[$((Self::$variant, $name),)*];

            /// The name it has in a file.
            #[must_use]
            pub fn name(self) -> &'static str {
                Self::ALL
                    .iter()
                    .find(|(kind, _)| *kind == self)
                    .map_or("", |(_, name)| name)
            }

            fn from_name(name: &[u8]) -> Option<Self> {
                let entry = Self::ALL.iter().find(|(_, other)| other.as_bytes() == name);
                entry.map(|(kind, _)| *kind)
            }
        }
    };
}

names! {
    /// What of the model is drawn (§13.6.4.4).
    RenderStyle {
        /// Textured and lit surfaces.
        Solid => "Solid",
        /// Surfaces with the edges of their triangles.
        SolidWireframe => "SolidWireframe",
        /// Surfaces that let through what is behind.
        Transparent => "Transparent",
        /// The same with edges.
        TransparentWireframe => "TransparentWireframe",
        /// The edges of the box around each part.
        BoundingBox => "BoundingBox",
        /// The sides of the box around each part, see-through.
        TransparentBoundingBox => "TransparentBoundingBox",
        /// The same with edges.
        TransparentBoundingBoxOutline => "TransparentBoundingBoxOutline",
        /// Edges only.
        Wireframe => "Wireframe",
        /// Edges, coloured by the light on the surfaces.
        ShadedWireframe => "ShadedWireframe",
        /// Edges that no surface hides.
        HiddenWireframe => "HiddenWireframe",
        /// The corners of triangles.
        Vertices => "Vertices",
        /// Corners, coloured by the light on the surfaces.
        ShadedVertices => "ShadedVertices",
        /// Outlines, with surfaces in one colour.
        Illustration => "Illustration",
        /// Outlines with lit surfaces.
        SolidOutline => "SolidOutline",
        /// Outlines with surfaces lit a little.
        ShadedIllustration => "ShadedIllustration",
    }
}

names! {
    /// How a model is lit (§13.6.4.5).
    Lighting {
        /// The lights in the model.
        Artwork => "Artwork",
        /// No light.
        None => "None",
        /// Blue-grey light from three sides.
        White => "White",
        /// Daylight.
        Day => "Day",
        /// Moonlight.
        Night => "Night",
        /// Strong contrast.
        Hard => "Hard",
        /// Red, green and blue light.
        Primary => "Primary",
        /// Blue light.
        Blue => "Blue",
        /// Red light.
        Red => "Red",
        /// Light along all axes.
        Cube => "Cube",
        /// Grey light as in design programs.
        Cad => "CAD",
        /// Light from the camera.
        Headlamp => "Headlamp",
    }
}

/// How a model or a part of it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderMode {
    /// What is drawn.
    pub style: RenderStyle,
    /// The colour of edges, corners and outlines (black if not stated).
    pub edge_color: Option<Rgb>,
    /// The colour of faces in illustrations (the background if not
    /// stated).
    pub face_color: Option<Rgb>,
    /// How opaque see-through styles are, 0 to 1 (0.5 if not stated).
    pub opacity: Option<f64>,
    /// The angle in degrees from which an edge counts as sharp (45 if not
    /// stated).
    pub crease: Option<f64>,
}

impl RenderMode {
    /// `style` with everything else as the reader has it.
    #[must_use]
    pub const fn new(style: RenderStyle) -> Self {
        Self {
            style,
            edge_color: None,
            face_color: None,
            opacity: None,
            crease: None,
        }
    }
}

/// The axis of the model that a cutting plane stands across.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Axis {
    /// The x axis.
    #[default]
    X,
    /// The y axis.
    Y,
    /// The z axis.
    Z,
}

/// A plane that cuts the model open.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "four entries of the file that do not depend on each other"
)]
pub struct CrossSection {
    /// A point on the plane, around which it is turned.
    pub center: Vector,
    /// The axis it stands across before it is turned.
    pub across: Axis,
    /// Turns around the two other axes, in degrees, in the order x, y, z.
    pub turns: [f64; 2],
    /// Whether the plane itself is shown.
    pub plane_visible: bool,
    /// The plane's colour and opacity (white at a half if not stated).
    pub plane: Option<(Rgb, f64)>,
    /// Whether the line where the plane meets the model is shown.
    pub cut_visible: bool,
    /// The colour of that line (green if not stated).
    pub cut_color: Option<Rgb>,
    /// See-through parts are not cut (PDF 2.0).
    pub spares_transparent: bool,
    /// The cut is closed with a surface (PDF 2.0).
    pub closed: bool,
}

impl Default for CrossSection {
    fn default() -> Self {
        Self {
            center: [0.0; 3],
            across: Axis::X,
            turns: [0.0; 2],
            plane_visible: true,
            plane: None,
            cut_visible: true,
            cut_color: None,
            spares_transparent: false,
            closed: false,
        }
    }
}

/// How a view shows one part of the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    /// The part's name in the model.
    pub name: String,
    /// How opaque it is, 0 to 1.
    pub opacity: Option<f64>,
    /// Whether it is shown.
    pub visible: Option<bool>,
    /// Where it stands, as 12 numbers like [`Camera::to_world`].
    pub placement: Option<[f64; 12]>,
    /// How it is drawn (PDF 2.0).
    pub render_mode: Option<RenderMode>,
}

/// A measured point, and the name of the part it is on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Anchor {
    /// The point.
    pub at: Vector,
    /// The part of the model.
    pub part: Option<String>,
}

/// What a measurement says.
#[derive(Clone, Debug, PartialEq)]
pub enum Measured {
    /// The distance between two points (`LD3`), or with `along` the
    /// distance between two parallel edges in that direction (`PD3`).
    Distance {
        /// The first point.
        from: Anchor,
        /// The second point.
        to: Anchor,
        /// The direction of the leader lines.
        along: Option<Vector>,
        /// The distance and its unit.
        value: (f64, String),
    },
    /// The angle between two edges (`AD3`).
    Angle {
        /// A point on the first edge.
        from: Anchor,
        /// A point on the second edge.
        to: Anchor,
        /// The directions of the two edges.
        directions: [Vector; 2],
        /// The angle in degrees.
        degrees: f64,
    },
    /// The radius of a round edge (`RD3`).
    Radius {
        /// The centre.
        center: Vector,
        /// A point on the edge.
        edge: Anchor,
        /// The ends of the arc.
        arc: Option<[Vector; 2]>,
        /// The value and its unit.
        value: (f64, String),
        /// The value is the diameter.
        diameter: bool,
    },
    /// A comment at a point (`3DC`).
    Comment(Anchor),
}

/// A measurement or comment stored with a view.
#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    /// What is measured.
    pub measured: Measured,
    /// The measurement's name.
    pub name: Option<String>,
    /// Text shown with it.
    pub text: Option<String>,
    /// Where the text stands.
    pub text_at: Vector,
    /// The direction in which the text is written.
    pub text_along: Vector,
    /// The direction that is up for the text. The text and the leader
    /// lines lie in the plane of these two directions.
    pub text_up: Vector,
    /// The size of the text in points (12 if not stated).
    pub text_size: Option<f64>,
    /// Its colour (white if not stated).
    pub color: Option<Rgb>,
    /// Digits after the point (3 if not stated).
    pub precision: Option<u32>,
}

// ----- reading ---------------------------------------------------------------------

struct Reader<'d, 'a>(&'d Document<'a>);

impl<'d, 'a> Reader<'d, 'a> {
    fn get(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Option<&'d Object<'a>> {
        Some(self.0.dereference(dict.get_optional(key)?))
    }

    fn sub(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Option<&'d Dictionary<'a>> {
        self.get(dict, key)?.as_dict().ok()
    }

    /// The dictionaries in the list `key`.
    fn items(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Vec<&'d Dictionary<'a>> {
        let items = self.get(dict, key).and_then(|list| list.as_array().ok());
        let items = items.into_iter().flatten().take(MEDIA_ITEMS_MAX);
        items
            .filter_map(|item| self.0.dereference(item).as_dict().ok())
            .collect()
    }

    fn text(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Option<String> {
        self.get(dict, key)?.as_str().ok().map(decode_text)
    }

    fn name(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Option<&'d [u8]> {
        self.get(dict, key)?.as_name().ok()
    }

    fn flag(&self, dict: &'d Dictionary<'a>, key: &[u8], default: bool) -> bool {
        let value = self.get(dict, key).and_then(|value| value.as_bool().ok());
        value.unwrap_or(default)
    }

    fn finite(&self, value: &'d Object<'a>) -> Option<f64> {
        let value = self.0.dereference(value).as_f64().ok()?;
        value.is_finite().then_some(value)
    }

    fn number(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Option<f64> {
        self.finite(dict.get_optional(key)?)
    }

    fn numbers<const N: usize>(&self, items: &'d [Object<'a>]) -> Option<[f64; N]> {
        let items: &[Object<'a>; N] = items.try_into().ok()?;
        let mut out = [0.0; N];
        for (out, item) in out.iter_mut().zip(items) {
            *out = self.finite(item)?;
        }
        Some(out)
    }

    fn array<const N: usize>(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Option<[f64; N]> {
        self.numbers(self.get(dict, key)?.as_array().ok()?)
    }

    /// A colour written as `[/DeviceRGB r g b]`.
    fn color(&self, dict: &'d Dictionary<'a>, key: &[u8]) -> Option<Rgb> {
        let (space, values) = self.get(dict, key)?.as_array().ok()?.split_first()?;
        let rgb = self.0.dereference(space).as_name().ok()? == b"DeviceRGB";
        rgb.then(|| self.numbers(values)).flatten()
    }

    fn camera(&self, view: &'d Dictionary<'a>) -> Option<Camera> {
        let to_world = self.array(view, b"C2W")?;
        let projection = self.sub(view, b"P").and_then(|projection| {
            match self.name(projection, b"Subtype")? {
                b"P" => Some(Projection::Perspective {
                    angle: self.number(projection, b"FOV")?,
                    near: self.number(projection, b"N").unwrap_or_default(),
                }),
                b"O" => Some(Projection::Orthographic(
                    self.number(projection, b"OS").unwrap_or(1.0),
                )),
                _ => None,
            }
        });
        Some(Camera {
            to_world,
            orbit: self.number(view, b"CO"),
            projection: projection.unwrap_or(Projection::Orthographic(1.0)),
        })
    }

    fn render_mode(&self, holder: &'d Dictionary<'a>) -> Option<RenderMode> {
        let mode = self.sub(holder, b"RM")?;
        Some(RenderMode {
            style: RenderStyle::from_name(self.name(mode, b"Subtype")?)?,
            edge_color: self.color(mode, b"AC"),
            face_color: self.color(mode, b"FC"),
            opacity: self.number(mode, b"O"),
            crease: self.number(mode, b"CV"),
        })
    }

    fn section(&self, dict: &'d Dictionary<'a>) -> Option<CrossSection> {
        let orientation = self.get(dict, b"O")?.as_array().ok()?;
        let mut across = None;
        let mut turns = Vec::with_capacity(2);
        for (value, axis) in orientation.iter().zip([Axis::X, Axis::Y, Axis::Z]) {
            match self.finite(value) {
                Some(turn) => turns.push(turn),
                None => across = Some(axis),
            }
        }
        let color = self.color(dict, b"PC");
        let opacity = self.number(dict, b"PO");
        Some(CrossSection {
            center: self.array(dict, b"C").unwrap_or_default(),
            across: across?,
            turns: turns.try_into().ok()?,
            plane_visible: self.flag(dict, b"PV", true),
            plane: (color.is_some() || opacity.is_some())
                .then(|| (color.unwrap_or([1.0; 3]), opacity.unwrap_or(0.5))),
            cut_visible: self.flag(dict, b"IV", true),
            cut_color: self.color(dict, b"IC"),
            spares_transparent: self.flag(dict, b"ST", false),
            closed: self.flag(dict, b"SC", false),
        })
    }

    fn node(&self, dict: &'d Dictionary<'a>) -> Option<Node> {
        Some(Node {
            name: self.text(dict, b"N")?,
            opacity: self.number(dict, b"O"),
            visible: self
                .get(dict, b"V")
                .and_then(|visible| visible.as_bool().ok()),
            placement: self.array(dict, b"M"),
            render_mode: self.render_mode(dict),
        })
    }

    fn measurement(&self, dict: &'d Dictionary<'a>) -> Option<Measurement> {
        let anchor = |at: &[u8], part: &[u8]| {
            Some(Anchor {
                at: self.array(dict, at)?,
                part: self.text(dict, part),
            })
        };
        let value = || {
            let unit = self.text(dict, b"U").unwrap_or_default();
            Some((self.number(dict, b"V")?, unit))
        };
        let up: Vector = self.array(dict, b"TY").unwrap_or([0.0, 1.0, 0.0]);
        let mut along = self.array(dict, b"TX");
        let kind = self.name(dict, b"Subtype")?;
        let measured = match kind {
            b"LD3" | b"PD3" => {
                let (from, to) = (anchor(b"A1", b"N1")?, anchor(b"A2", b"N2")?);
                let normal: Option<Vector> = self.array(dict, b"AP");
                along = along.or_else(|| Some(cross(up, normal?)));
                Measured::Distance {
                    from,
                    to,
                    along: self.array(dict, b"D1").filter(|_| kind == b"PD3"),
                    value: value()?,
                }
            }
            b"AD3" => {
                let angle = self.number(dict, b"V")?;
                Measured::Angle {
                    from: anchor(b"A1", b"N1")?,
                    to: anchor(b"A2", b"N2")?,
                    directions: [self.array(dict, b"D1")?, self.array(dict, b"D2")?],
                    degrees: if self.flag(dict, b"DR", true) {
                        angle
                    } else {
                        angle.to_degrees()
                    },
                }
            }
            b"RD3" => {
                let ends = (self.array(dict, b"A3"), self.array(dict, b"A4"));
                Measured::Radius {
                    center: self.array(dict, b"A1")?,
                    edge: anchor(b"A2", b"N2")?,
                    arc: match ends {
                        (Some(first), Some(last)) => Some([first, last]),
                        _ => None,
                    },
                    value: value()?,
                    diameter: !self.flag(dict, b"R", true),
                }
            }
            b"3DC" => Measured::Comment(anchor(b"A1", b"N1")?),
            _ => return None,
        };
        let precision = self.get(dict, b"P").and_then(|value| value.as_i64().ok());
        Some(Measurement {
            measured,
            name: self.text(dict, b"TRL"),
            text: self.text(dict, b"UT"),
            text_at: self.array(dict, b"TP")?,
            text_along: along.unwrap_or([1.0, 0.0, 0.0]),
            text_up: up,
            text_size: self.number(dict, b"TS"),
            color: self.array(dict, b"C"),
            precision: precision.and_then(|digits| u32::try_from(digits).ok()),
        })
    }

    fn view(&self, dict: &'d Dictionary<'a>) -> View {
        let background = self.sub(dict, b"BG");
        View {
            name: self.text(dict, b"XN").unwrap_or_default(),
            internal_name: self.text(dict, b"IN"),
            camera: self.camera(dict),
            background: background.and_then(|background| self.array(background, b"C")),
            render_mode: self.render_mode(dict),
            lighting: self
                .sub(dict, b"LS")
                .and_then(|lighting| self.name(lighting, b"Subtype"))
                .and_then(Lighting::from_name),
            sections: self
                .items(dict, b"SA")
                .into_iter()
                .filter_map(|section| self.section(section))
                .collect(),
            nodes: self
                .items(dict, b"NA")
                .into_iter()
                .filter_map(|node| self.node(node))
                .collect(),
            restore_nodes: self.flag(dict, b"NR", false),
            measurements: self
                .items(dict, b"MA")
                .into_iter()
                .filter_map(|measure| self.measurement(measure))
                .collect(),
        }
    }
}

fn cross([a, b, c]: Vector, [x, y, z]: Vector) -> Vector {
    [b * z - c * y, c * x - a * z, a * y - b * x]
}

/// The model stream of the 3D annotation `annotation`.
fn model_of(document: &Document<'_>, annotation: ObjectId) -> OpsResult<ObjectId> {
    let missing = || invalid("the object is not a 3D annotation with a model of its own");
    let dict = document.get_dictionary(annotation).map_err(|_| missing())?;
    let mut model = dict.get(b"3DD").and_then(Object::as_reference);
    if let Ok(id) = model
        && let Ok(Object::Dictionary(reference)) = document.get_object(id)
    {
        model = reference.get(b"3DD").and_then(Object::as_reference);
    }
    let model = model.map_err(|_| missing())?;
    let is_stream = document
        .get_object(model)
        .is_ok_and(|object| object.as_stream().is_ok());
    is_stream.then_some(model).ok_or_else(missing)
}

/// The views of the 3D annotation `annotation`, in order. What a view says
/// in a way that breaks the rules of PDF is left out of it.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is not a 3D annotation.
pub fn read_views(document: &Document<'_>, annotation: ObjectId) -> OpsResult<Vec<View>> {
    let model = model_of(document, annotation)?;
    let reader = Reader(document);
    let stream = document
        .get_object(model)
        .and_then(Object::as_stream)
        .map_err(|_| invalid("the 3D model is not a stream"))?;
    let views = reader.items(&stream.dict, b"VA").into_iter();
    Ok(views.map(|view| reader.view(view)).collect())
}

// ----- writing ---------------------------------------------------------------------

fn array(values: &[f64]) -> Object<'static> {
    Object::Array(values.iter().copied().map(number).collect())
}

fn color(rgb: Rgb) -> Object<'static> {
    let mut list = vec![Object::name("DeviceRGB")];
    list.extend(rgb.map(number));
    Object::Array(list)
}

fn typed(kind: &str, subtype: Option<&str>) -> Dictionary<'static> {
    let mut dict = Dictionary::with_capacity(8);
    dict.set("Type", Object::name(kind));
    if let Some(subtype) = subtype {
        dict.set("Subtype", Object::name(subtype));
    }
    dict
}

fn unit(value: f64) -> bool {
    (0.0..=1.0).contains(&value)
}

/// Refuses numbers that PDF cannot hold.
fn finite<'n>(values: impl IntoIterator<Item = &'n f64>) -> OpsResult<()> {
    if values.into_iter().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err(invalid("a number of a 3D view is not finite"))
    }
}

fn render_mode(mode: &RenderMode) -> OpsResult<Dictionary<'static>> {
    let mut dict = typed("3DRenderMode", Some(mode.style.name()));
    for (key, rgb) in [("AC", mode.edge_color), ("FC", mode.face_color)] {
        if let Some(rgb) = rgb {
            check_color(rgb)?;
            dict.set(key, color(rgb));
        }
    }
    if let Some(opacity) = mode.opacity {
        if !unit(opacity) {
            return Err(invalid("an opacity lies between 0 and 1"));
        }
        dict.set("O", number(opacity));
    }
    if let Some(crease) = mode.crease {
        finite([&crease])?;
        dict.set("CV", number(crease));
    }
    Ok(dict)
}

fn check_color(rgb: Rgb) -> OpsResult<()> {
    if rgb.into_iter().all(unit) {
        Ok(())
    } else {
        Err(invalid("the parts of a colour lie between 0 and 1"))
    }
}

fn camera(camera: &Camera, view: &mut Dictionary<'static>) -> OpsResult<()> {
    finite(&camera.to_world)?;
    view.set("MS", Object::name("M"));
    view.set("C2W", array(&camera.to_world));
    if let Some(orbit) = camera.orbit {
        if !orbit.is_finite() || orbit < 0.0 {
            return Err(invalid("a camera turns around a point in front of it"));
        }
        view.set("CO", number(orbit));
    }
    let mut projection = Dictionary::with_capacity(5);
    match camera.projection {
        Projection::Perspective { angle, near }
            if angle > 0.0 && angle <= 180.0 && near > 0.0 && near.is_finite() =>
        {
            projection.set("Subtype", Object::name("P"));
            // The near limit is ours, not found from the model.
            projection.set("CS", Object::name("XNF"));
            projection.set("N", number(near));
            projection.set("FOV", number(angle));
            projection.set("PS", Object::name("Min"));
        }
        Projection::Orthographic(scale) if scale > 0.0 && scale.is_finite() => {
            projection.set("Subtype", Object::name("O"));
            projection.set("OS", number(scale));
        }
        _ => {
            return Err(invalid(
                "a view needs an angle and a near limit, or a scale, above 0",
            ));
        }
    }
    view.set("P", projection);
    Ok(())
}

fn section(section: &CrossSection) -> OpsResult<Dictionary<'static>> {
    finite(section.center.iter().chain(&section.turns))?;
    let mut dict = typed("3DCrossSection", None);
    dict.set("C", array(&section.center));
    let mut orientation: Vec<_> = section.turns.map(number).into();
    let at = match section.across {
        Axis::X => 0,
        Axis::Y => 1,
        Axis::Z => 2,
    };
    orientation.insert(at, Object::Null);
    dict.set("O", Object::Array(orientation));
    if let Some((rgb, opacity)) = section.plane {
        check_color(rgb)?;
        if !unit(opacity) {
            return Err(invalid("an opacity lies between 0 and 1"));
        }
        dict.set("PC", color(rgb));
        dict.set("PO", number(opacity));
    }
    dict.set("PV", section.plane_visible);
    dict.set("IV", section.cut_visible);
    if let Some(rgb) = section.cut_color {
        check_color(rgb)?;
        dict.set("IC", color(rgb));
    }
    for (key, on) in [("ST", section.spares_transparent), ("SC", section.closed)] {
        if on {
            dict.set(key, true);
        }
    }
    Ok(dict)
}

fn node(document: &Document<'_>, node: &Node) -> OpsResult<Dictionary<'static>> {
    let mut dict = typed("3DNode", None);
    dict.set("N", text_object_for(document, &node.name));
    if let Some(opacity) = node.opacity {
        if !unit(opacity) {
            return Err(invalid("an opacity lies between 0 and 1"));
        }
        dict.set("O", number(opacity));
    }
    if let Some(visible) = node.visible {
        dict.set("V", visible);
    }
    if let Some(placement) = &node.placement {
        finite(placement)?;
        dict.set("M", array(placement));
    }
    if let Some(mode) = &node.render_mode {
        dict.set("RM", render_mode(mode)?);
    }
    Ok(dict)
}

fn measurement(document: &Document<'_>, item: &Measurement) -> OpsResult<Dictionary<'static>> {
    let mut dict = Dictionary::with_capacity(20);
    dict.set("Type", Object::name("3DMeasure"));
    let mut points = vec![
        ("TP", item.text_at),
        ("TX", item.text_along),
        ("TY", item.text_up),
        ("AP", cross(item.text_along, item.text_up)),
    ];
    let mut parts = Vec::new();
    let mut value = None;
    let kind = match &item.measured {
        Measured::Distance {
            from,
            to,
            along,
            value: distance,
        } => {
            points.extend([("A1", from.at), ("A2", to.at)]);
            parts.extend([("N1", &from.part), ("N2", &to.part)]);
            value = Some((distance.0, Some(&distance.1)));
            points.retain(|(key, _)| *key != "TX");
            match along {
                Some(along) => {
                    points.push(("D1", *along));
                    "PD3"
                }
                None => "LD3",
            }
        }
        Measured::Angle {
            from,
            to,
            directions,
            degrees,
        } => {
            points.extend([("A1", from.at), ("A2", to.at)]);
            points.extend([("D1", directions[0]), ("D2", directions[1])]);
            parts.extend([("N1", &from.part), ("N2", &to.part)]);
            value = Some((*degrees, None));
            dict.set("DR", true);
            "AD3"
        }
        Measured::Radius {
            center,
            edge,
            arc,
            value: radius,
            diameter,
        } => {
            points.extend([("A1", *center), ("A2", edge.at)]);
            if let Some([first, last]) = arc {
                points.extend([("A3", *first), ("A4", *last)]);
            }
            parts.push(("N2", &edge.part));
            value = Some((radius.0, Some(&radius.1)));
            dict.set("R", !diameter);
            "RD3"
        }
        Measured::Comment(anchor) => {
            points.truncate(1);
            points.push(("A1", anchor.at));
            parts.push(("N1", &anchor.part));
            "3DC"
        }
    };
    dict.set("Subtype", Object::name(kind));
    for (key, point) in points {
        finite(&point)?;
        dict.set(key, array(&point));
    }
    for (key, part) in parts {
        if let Some(part) = part {
            dict.set(key, text_object_for(document, part));
        }
    }
    if let Some((amount, unit)) = value {
        finite([&amount])?;
        dict.set("V", number(amount));
        if let Some(unit) = unit {
            dict.set("U", text_object_for(document, unit));
        }
        if let Some(digits) = item.precision {
            dict.set("P", i64::from(digits));
        }
    }
    for (key, text) in [("TRL", &item.name), ("UT", &item.text)] {
        if let Some(text) = text {
            dict.set(key, text_object_for(document, text));
        }
    }
    if let Some(size) = item.text_size {
        if !size.is_finite() || size <= 0.0 {
            return Err(invalid("the text of a measurement has a size above 0"));
        }
        dict.set("TS", number(size));
    }
    if let Some(rgb) = item.color {
        check_color(rgb)?;
        dict.set("C", array(&rgb));
    }
    Ok(dict)
}

fn view_dictionary(document: &Document<'_>, view: &View) -> OpsResult<Dictionary<'static>> {
    if view.name.is_empty() {
        return Err(invalid("a 3D view needs a name"));
    }
    let mut dict = typed("3DView", None);
    dict.set("XN", text_object_for(document, &view.name));
    if let Some(name) = &view.internal_name {
        dict.set("IN", text_object_for(document, name));
    }
    if let Some(place) = &view.camera {
        camera(place, &mut dict)?;
    }
    if let Some(rgb) = view.background {
        check_color(rgb)?;
        let mut background = typed("3DBG", Some("SC"));
        background.set("CS", Object::name("DeviceRGB"));
        background.set("C", array(&rgb));
        dict.set("BG", background);
    }
    if let Some(mode) = &view.render_mode {
        dict.set("RM", render_mode(mode)?);
    }
    if let Some(lighting) = view.lighting {
        dict.set("LS", typed("3DLightingScheme", Some(lighting.name())));
    }
    let mut put = |key: &str, items: Vec<Dictionary<'static>>| {
        if !items.is_empty() {
            let items = items.into_iter().map(Object::Dictionary).collect();
            dict.set(key, Object::Array(items));
        }
    };
    let sections: OpsResult<_> = view.sections.iter().map(section).collect();
    put("SA", sections?);
    let nodes: OpsResult<_> = view.nodes.iter().map(|part| node(document, part)).collect();
    put("NA", nodes?);
    let measurements = view.measurements.iter();
    let measurements: OpsResult<_> = measurements
        .map(|item| measurement(document, item))
        .collect();
    put("MA", measurements?);
    if view.restore_nodes {
        dict.set("NR", true);
    }
    Ok(dict)
}

/// Replaces the views of the 3D annotation `annotation`. The reader starts
/// with the first one. With no views, it starts with the model's own.
///
/// A model that several annotations share has one list of views.
///
/// # Errors
/// [`OpsError::Invalid`] when the object is not a 3D annotation, a view
/// has no name, a number is not finite, or a colour, an opacity, an angle
/// or a size is out of its range; [`OpsError::Unsupported`] when a view
/// has measurements, parts with a render mode or the PDF 2.0 entries of a
/// cross section and the document is not PDF 2.0; [`OpsError::Limit`]
/// above [`MEDIA_ITEMS_MAX`] views, or sections, parts or measurements of
/// one view.
pub fn set_views(
    document: &mut Document<'_>,
    annotation: ObjectId,
    views: &[View],
) -> OpsResult<()> {
    let model = model_of(document, annotation)?;
    let new = |view: &View| {
        !view.measurements.is_empty()
            || view.nodes.iter().any(|node| node.render_mode.is_some())
            || view
                .sections
                .iter()
                .any(|section| section.spares_transparent || section.closed)
    };
    if views.iter().any(new) {
        require_pdf20(document)?;
    }
    let longest = views
        .iter()
        .flat_map(|view| {
            let lengths = [&view.sections.len(), &view.nodes.len()].map(|n| *n);
            lengths.into_iter().chain([view.measurements.len()])
        })
        .chain([views.len()])
        .max();
    if longest > Some(MEDIA_ITEMS_MAX) {
        return Err(OpsError::Limit("items of a 3D view"));
    }
    let views: OpsResult<Vec<_>> = views
        .iter()
        .map(|view| view_dictionary(document, view))
        .collect();
    let views: Vec<Object<'static>> = views?
        .into_iter()
        .map(|view| Object::Reference(document.add_object(view)))
        .collect();
    let model = document.get_object_mut(model).map_err(OpsError::from)?;
    let model = &mut model.as_stream_mut().map_err(OpsError::from)?.dict;
    if views.is_empty() {
        model.remove(b"VA");
        model.remove(b"DV");
    } else {
        model.set("VA", Object::Array(views));
        model.set("DV", 0);
    }
    Ok(())
}

/// One argument of a command to a rich media annotation.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandArgument {
    /// A text.
    Text(String),
    /// A number.
    Number(f64),
    /// Yes or no.
    Flag(bool),
}

/// An action that sends `command` with `arguments` to what the rich media
/// annotation `target` plays. What commands there are is a matter of what
/// it plays; the standard names none for all.
///
/// # Errors
/// [`OpsError::Unsupported`] below PDF 2.0; [`OpsError::Invalid`] when the
/// object is not a rich media annotation, the command is empty or a number
/// is not finite; [`OpsError::Limit`] above [`MEDIA_ITEMS_MAX`] arguments.
pub fn rich_media_command_action(
    document: &Document<'_>,
    target: ObjectId,
    command: &str,
    arguments: &[CommandArgument],
) -> OpsResult<Dictionary<'static>> {
    require_pdf20(document)?;
    let is_rich_media = document
        .get_dictionary(target)
        .and_then(|annotation| annotation.get(b"Subtype"))
        .and_then(Object::as_name)
        .is_ok_and(|subtype| subtype == b"RichMedia");
    if !is_rich_media {
        return Err(invalid("the object is not a rich media annotation"));
    }
    if command.is_empty() {
        return Err(invalid("the command is empty"));
    }
    if arguments.len() > MEDIA_ITEMS_MAX {
        return Err(OpsError::Limit("arguments of a command"));
    }
    let mut list = Vec::with_capacity(arguments.len());
    for argument in arguments {
        list.push(match argument {
            CommandArgument::Text(text) => text_object_for(document, text),
            CommandArgument::Number(value) => {
                finite([value])?;
                number(*value)
            }
            CommandArgument::Flag(flag) => Object::Boolean(*flag),
        });
    }
    let mut sent = typed("RichMediaCommand", None);
    sent.set("C", text_object_for(document, command));
    if !list.is_empty() {
        sent.set("A", Object::Array(list));
    }
    let mut action = Dictionary::with_capacity(4);
    action.set("Type", Object::name("Action"));
    action.set("S", Object::name("RichMediaExecute"));
    action.set("TA", target);
    action.set("CMD", sent);
    Ok(action)
}

/// The command and its arguments in the action `action`, and the
/// annotation it goes to, or `None` when it is another kind of action.
#[must_use]
pub fn rich_media_command(
    document: &Document<'_>,
    action: &Dictionary<'_>,
) -> Option<(ObjectId, String, Vec<CommandArgument>)> {
    let reader = Reader(document);
    if reader.name(action, b"S")? != b"RichMediaExecute" {
        return None;
    }
    let target = action.get(b"TA").ok()?.as_reference().ok()?;
    let command = reader.sub(action, b"CMD")?;
    let argument = |value: &Object<'_>| match document.dereference(value) {
        Object::Boolean(flag) => Some(CommandArgument::Flag(*flag)),
        other => match other.as_f64() {
            Ok(value) => Some(CommandArgument::Number(value)),
            Err(_) => Some(CommandArgument::Text(decode_text(other.as_str().ok()?))),
        },
    };
    let arguments = match reader.get(command, b"A") {
        None => Vec::new(),
        Some(Object::Array(list)) => {
            let list = list.iter().take(MEDIA_ITEMS_MAX);
            list.filter_map(argument).collect()
        }
        Some(single) => argument(single).into_iter().collect(),
    };
    Some((target, reader.text(command, b"C")?, arguments))
}
