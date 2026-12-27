//! Interned names: element and attribute local names as small integers.
//!
//! Every name the tree builder or the default policy looks at is a static
//! atom with a compile-time constant (for example [`Name::DIV`]). Other
//! names met while parsing are interned per document by [`Interner`] and
//! get ids above the static range, so all name comparisons are integer
//! comparisons and allow-lists are bit sets.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::OnceLock;

/// An interned element or attribute local name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(pub(crate) u32);

macro_rules! atoms {
    ($($ident:ident = $text:literal,)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum AtomIndex { $($ident,)* Count }

        /// Text of every static atom, indexed by id.
        pub(crate) static STATIC_NAMES: [&str; AtomIndex::Count as usize] = [$($text,)*];

        #[allow(missing_docs)]
        impl Name {
            $(pub const $ident: Name = Name(AtomIndex::$ident as u32);)*
        }
    };
}

atoms! {
    A = "a",
    ABBR = "abbr",
    ACRONYM = "acronym",
    ADDRESS = "address",
    APPLET = "applet",
    AREA = "area",
    ARTICLE = "article",
    ASIDE = "aside",
    AUDIO = "audio",
    B = "b",
    BASE = "base",
    BASEFONT = "basefont",
    BDI = "bdi",
    BDO = "bdo",
    BGSOUND = "bgsound",
    BIG = "big",
    BLINK = "blink",
    BLOCKQUOTE = "blockquote",
    BODY = "body",
    BR = "br",
    BUTTON = "button",
    CANVAS = "canvas",
    CAPTION = "caption",
    CENTER = "center",
    CITE = "cite",
    CODE = "code",
    COL = "col",
    COLGROUP = "colgroup",
    DATA = "data",
    DATALIST = "datalist",
    DD = "dd",
    DEL = "del",
    DETAILS = "details",
    DFN = "dfn",
    DIALOG = "dialog",
    DIR = "dir",
    DIV = "div",
    DL = "dl",
    DT = "dt",
    EM = "em",
    EMBED = "embed",
    FIELDSET = "fieldset",
    FIGCAPTION = "figcaption",
    FIGURE = "figure",
    FONT = "font",
    FOOTER = "footer",
    FORM = "form",
    FRAME = "frame",
    FRAMESET = "frameset",
    H1 = "h1",
    H2 = "h2",
    H3 = "h3",
    H4 = "h4",
    H5 = "h5",
    H6 = "h6",
    HEAD = "head",
    HEADER = "header",
    HGROUP = "hgroup",
    HR = "hr",
    HTML = "html",
    I = "i",
    IFRAME = "iframe",
    IMAGE = "image",
    IMG = "img",
    INPUT = "input",
    INS = "ins",
    KBD = "kbd",
    KEYGEN = "keygen",
    LABEL = "label",
    LEGEND = "legend",
    LI = "li",
    LINK = "link",
    LISTING = "listing",
    MAIN = "main",
    MAP = "map",
    MARK = "mark",
    MARQUEE = "marquee",
    MENU = "menu",
    MENUITEM = "menuitem",
    META = "meta",
    METER = "meter",
    NAV = "nav",
    NOBR = "nobr",
    NOEMBED = "noembed",
    NOFRAMES = "noframes",
    NOSCRIPT = "noscript",
    OBJECT = "object",
    OL = "ol",
    OPTGROUP = "optgroup",
    OPTION = "option",
    OUTPUT = "output",
    P = "p",
    PARAM = "param",
    PICTURE = "picture",
    PLAINTEXT = "plaintext",
    PRE = "pre",
    PROGRESS = "progress",
    Q = "q",
    RB = "rb",
    RP = "rp",
    RT = "rt",
    RTC = "rtc",
    RUBY = "ruby",
    S = "s",
    SAMP = "samp",
    SCRIPT = "script",
    SEARCH = "search",
    SECTION = "section",
    SELECT = "select",
    SLOT = "slot",
    SMALL = "small",
    SOURCE = "source",
    SPAN = "span",
    STRIKE = "strike",
    STRONG = "strong",
    STYLE = "style",
    SUB = "sub",
    SUMMARY = "summary",
    SUP = "sup",
    TABLE = "table",
    TBODY = "tbody",
    TD = "td",
    TEMPLATE = "template",
    TEXTAREA = "textarea",
    TFOOT = "tfoot",
    TH = "th",
    THEAD = "thead",
    TIME = "time",
    TITLE = "title",
    TR = "tr",
    TRACK = "track",
    TT = "tt",
    U = "u",
    UL = "ul",
    VAR = "var",
    VIDEO = "video",
    WBR = "wbr",
    XMP = "xmp",
    SVG = "svg",
    ALT_GLYPH = "altGlyph",
    ALT_GLYPH_DEF = "altGlyphDef",
    ALT_GLYPH_ITEM = "altGlyphItem",
    ANIMATE = "animate",
    ANIMATE_COLOR = "animateColor",
    ANIMATE_MOTION = "animateMotion",
    ANIMATE_TRANSFORM = "animateTransform",
    CIRCLE = "circle",
    CLIP_PATH = "clipPath",
    DEFS = "defs",
    DESC = "desc",
    ELLIPSE = "ellipse",
    FE_BLEND = "feBlend",
    FE_COLOR_MATRIX = "feColorMatrix",
    FE_COMPONENT_TRANSFER = "feComponentTransfer",
    FE_COMPOSITE = "feComposite",
    FE_CONVOLVE_MATRIX = "feConvolveMatrix",
    FE_DIFFUSE_LIGHTING = "feDiffuseLighting",
    FE_DISPLACEMENT_MAP = "feDisplacementMap",
    FE_DISTANT_LIGHT = "feDistantLight",
    FE_DROP_SHADOW = "feDropShadow",
    FE_FLOOD = "feFlood",
    FE_FUNC_A = "feFuncA",
    FE_FUNC_B = "feFuncB",
    FE_FUNC_G = "feFuncG",
    FE_FUNC_R = "feFuncR",
    FE_GAUSSIAN_BLUR = "feGaussianBlur",
    FE_IMAGE = "feImage",
    FE_MERGE = "feMerge",
    FE_MERGE_NODE = "feMergeNode",
    FE_MORPHOLOGY = "feMorphology",
    FE_OFFSET = "feOffset",
    FE_POINT_LIGHT = "fePointLight",
    FE_SPECULAR_LIGHTING = "feSpecularLighting",
    FE_SPOT_LIGHT = "feSpotLight",
    FE_TILE = "feTile",
    FE_TURBULENCE = "feTurbulence",
    FILTER = "filter",
    FOREIGN_OBJECT = "foreignObject",
    G = "g",
    GLYPH = "glyph",
    GLYPH_REF = "glyphRef",
    HKERN = "hkern",
    LINE = "line",
    LINEAR_GRADIENT = "linearGradient",
    MARKER = "marker",
    MASK = "mask",
    METADATA = "metadata",
    MPATH = "mpath",
    PATH = "path",
    PATTERN = "pattern",
    POLYGON = "polygon",
    POLYLINE = "polyline",
    RADIAL_GRADIENT = "radialGradient",
    RECT = "rect",
    SET = "set",
    STOP = "stop",
    SWITCH = "switch",
    SYMBOL = "symbol",
    TEXT = "text",
    TEXT_PATH = "textPath",
    TREF = "tref",
    TSPAN = "tspan",
    USE = "use",
    VIEW = "view",
    VKERN = "vkern",
    MATH = "math",
    MACTION = "maction",
    ANNOTATION = "annotation",
    ANNOTATION_XML = "annotation-xml",
    MALIGNGROUP = "maligngroup",
    MALIGNMARK = "malignmark",
    MENCLOSE = "menclose",
    MERROR = "merror",
    MFENCED = "mfenced",
    MFRAC = "mfrac",
    MGLYPH = "mglyph",
    MI = "mi",
    MLABELEDTR = "mlabeledtr",
    MLONGDIV = "mlongdiv",
    MMULTISCRIPTS = "mmultiscripts",
    MN = "mn",
    MO = "mo",
    MOVER = "mover",
    MPADDED = "mpadded",
    MPHANTOM = "mphantom",
    MPRESCRIPTS = "mprescripts",
    MROOT = "mroot",
    MROW = "mrow",
    MS = "ms",
    MSCARRIES = "mscarries",
    MSCARRY = "mscarry",
    MSGROUP = "msgroup",
    MSLINE = "msline",
    MSPACE = "mspace",
    MSQRT = "msqrt",
    MSROW = "msrow",
    MSTACK = "mstack",
    MSTYLE = "mstyle",
    MSUB = "msub",
    MSUBSUP = "msubsup",
    MSUP = "msup",
    MTABLE = "mtable",
    MTD = "mtd",
    MTEXT = "mtext",
    MTR = "mtr",
    MUNDER = "munder",
    MUNDEROVER = "munderover",
    NONE = "none",
    SEMANTICS = "semantics",
    ACCEPT = "accept",
    ACCEPT_CHARSET = "accept-charset",
    ACCESSKEY = "accesskey",
    ACTION = "action",
    ALIGN = "align",
    ALINK = "alink",
    ALLOW = "allow",
    ALT = "alt",
    ARCHIVE = "archive",
    AUTOCAPITALIZE = "autocapitalize",
    AUTOCOMPLETE = "autocomplete",
    AUTOFOCUS = "autofocus",
    AUTOPICTUREINPICTURE = "autopictureinpicture",
    AUTOPLAY = "autoplay",
    AXIS = "axis",
    BACKGROUND = "background",
    BGCOLOR = "bgcolor",
    BORDER = "border",
    CAPTURE = "capture",
    CELLPADDING = "cellpadding",
    CELLSPACING = "cellspacing",
    CHAR = "char",
    CHAROFF = "charoff",
    CHARSET = "charset",
    CHECKED = "checked",
    CLASS = "class",
    CLASSID = "classid",
    CLEAR = "clear",
    CODEBASE = "codebase",
    CODETYPE = "codetype",
    COLOR = "color",
    COLS = "cols",
    COLSPAN = "colspan",
    COMPACT = "compact",
    CONTENT = "content",
    CONTENTEDITABLE = "contenteditable",
    CONTROLS = "controls",
    CONTROLSLIST = "controlslist",
    COORDS = "coords",
    CROSSORIGIN = "crossorigin",
    DATETIME = "datetime",
    DECLARE = "declare",
    DECODING = "decoding",
    DEFAULT = "default",
    DEFER = "defer",
    DIRNAME = "dirname",
    DISABLED = "disabled",
    DISABLEPICTUREINPICTURE = "disablepictureinpicture",
    DISABLEREMOTEPLAYBACK = "disableremoteplayback",
    DOWNLOAD = "download",
    DRAGGABLE = "draggable",
    ENCTYPE = "enctype",
    ENTERKEYHINT = "enterkeyhint",
    FACE = "face",
    FOR = "for",
    FORMACTION = "formaction",
    FORMENCTYPE = "formenctype",
    FORMMETHOD = "formmethod",
    FORMNOVALIDATE = "formnovalidate",
    FORMTARGET = "formtarget",
    FRAMEBORDER = "frameborder",
    HEADERS = "headers",
    HEIGHT = "height",
    HIDDEN = "hidden",
    HIGH = "high",
    HREF = "href",
    HREFLANG = "hreflang",
    HSPACE = "hspace",
    HTTP_EQUIV = "http-equiv",
    ID = "id",
    INERT = "inert",
    INPUTMODE = "inputmode",
    INTEGRITY = "integrity",
    IS = "is",
    ISMAP = "ismap",
    ITEMID = "itemid",
    ITEMPROP = "itemprop",
    ITEMREF = "itemref",
    ITEMSCOPE = "itemscope",
    ITEMTYPE = "itemtype",
    KIND = "kind",
    LANG = "lang",
    LANGUAGE = "language",
    LIST = "list",
    LOADING = "loading",
    LONGDESC = "longdesc",
    LOOP = "loop",
    LOW = "low",
    MANIFEST = "manifest",
    MARGINHEIGHT = "marginheight",
    MARGINWIDTH = "marginwidth",
    MAX = "max",
    MAXLENGTH = "maxlength",
    MEDIA = "media",
    METHOD = "method",
    MIN = "min",
    MINLENGTH = "minlength",
    MULTIPLE = "multiple",
    MUTED = "muted",
    NAME = "name",
    NOHREF = "nohref",
    NONCE = "nonce",
    NOSHADE = "noshade",
    NOVALIDATE = "novalidate",
    NOWRAP = "nowrap",
    OPEN = "open",
    OPTIMUM = "optimum",
    PING = "ping",
    PLACEHOLDER = "placeholder",
    PLAYSINLINE = "playsinline",
    POPOVER = "popover",
    POPOVERTARGET = "popovertarget",
    POPOVERTARGETACTION = "popovertargetaction",
    POSTER = "poster",
    PRELOAD = "preload",
    PROMPT = "prompt",
    PUBDATE = "pubdate",
    RADIOGROUP = "radiogroup",
    READONLY = "readonly",
    REFERRERPOLICY = "referrerpolicy",
    REL = "rel",
    REQUIRED = "required",
    REV = "rev",
    REVERSED = "reversed",
    ROLE = "role",
    ROWS = "rows",
    ROWSPAN = "rowspan",
    RULES = "rules",
    SANDBOX = "sandbox",
    SCOPE = "scope",
    SCROLLING = "scrolling",
    SELECTED = "selected",
    SHAPE = "shape",
    SIZE = "size",
    SIZES = "sizes",
    SPELLCHECK = "spellcheck",
    SRC = "src",
    SRCDOC = "srcdoc",
    SRCLANG = "srclang",
    SRCSET = "srcset",
    STANDBY = "standby",
    START = "start",
    STEP = "step",
    TABINDEX = "tabindex",
    TARGET = "target",
    TRANSLATE = "translate",
    TYPE = "type",
    USEMAP = "usemap",
    VALIGN = "valign",
    VALUE = "value",
    VALUETYPE = "valuetype",
    VLINK = "vlink",
    VSPACE = "vspace",
    WIDTH = "width",
    WRAP = "wrap",
    XMLNS = "xmlns",
    ACCENT_HEIGHT = "accent-height",
    ACCUMULATE = "accumulate",
    ADDITIVE = "additive",
    ALIGNMENT_BASELINE = "alignment-baseline",
    ASCENT = "ascent",
    ATTRIBUTE_NAME = "attributeName",
    ATTRIBUTE_TYPE = "attributeType",
    AZIMUTH = "azimuth",
    BASE_FREQUENCY = "baseFrequency",
    BASELINE_SHIFT = "baseline-shift",
    BEGIN = "begin",
    BIAS = "bias",
    BY = "by",
    CLIP = "clip",
    CLIP_PATH_UNITS = "clipPathUnits",
    CLIP_PATH_ATTR = "clip-path",
    CLIP_RULE = "clip-rule",
    COLOR_INTERPOLATION = "color-interpolation",
    COLOR_INTERPOLATION_FILTERS = "color-interpolation-filters",
    COLOR_PROFILE = "color-profile",
    COLOR_RENDERING = "color-rendering",
    CX = "cx",
    CY = "cy",
    D = "d",
    DX = "dx",
    DY = "dy",
    DIFFUSE_CONSTANT = "diffuseConstant",
    DIRECTION = "direction",
    DISPLAY = "display",
    DIVISOR = "divisor",
    DUR = "dur",
    EDGE_MODE = "edgeMode",
    ELEVATION = "elevation",
    END = "end",
    EXPONENT = "exponent",
    FILL = "fill",
    FILL_OPACITY = "fill-opacity",
    FILL_RULE = "fill-rule",
    FILTER_RES = "filterRes",
    FILTER_UNITS = "filterUnits",
    FLOOD_COLOR = "flood-color",
    FLOOD_OPACITY = "flood-opacity",
    FONT_FAMILY = "font-family",
    FONT_SIZE = "font-size",
    FONT_SIZE_ADJUST = "font-size-adjust",
    FONT_STRETCH = "font-stretch",
    FONT_STYLE = "font-style",
    FONT_VARIANT = "font-variant",
    FONT_WEIGHT = "font-weight",
    FR = "fr",
    FROM = "from",
    FX = "fx",
    FY = "fy",
    G1 = "g1",
    G2 = "g2",
    GLYPH_NAME = "glyph-name",
    GLYPH_ORIENTATION_HORIZONTAL = "glyph-orientation-horizontal",
    GLYPH_ORIENTATION_VERTICAL = "glyph-orientation-vertical",
    GRADIENT_TRANSFORM = "gradientTransform",
    GRADIENT_UNITS = "gradientUnits",
    IMAGE_RENDERING = "image-rendering",
    IN = "in",
    IN2 = "in2",
    INTERCEPT = "intercept",
    K = "k",
    K1 = "k1",
    K2 = "k2",
    K3 = "k3",
    K4 = "k4",
    KERNING = "kerning",
    KERNEL_MATRIX = "kernelMatrix",
    KERNEL_UNIT_LENGTH = "kernelUnitLength",
    KEY_POINTS = "keyPoints",
    KEY_SPLINES = "keySplines",
    KEY_TIMES = "keyTimes",
    LENGTH_ADJUST = "lengthAdjust",
    LETTER_SPACING = "letter-spacing",
    LIGHTING_COLOR = "lighting-color",
    LIMITING_CONE_ANGLE = "limitingConeAngle",
    LOCAL = "local",
    MARKER_END = "marker-end",
    MARKER_MID = "marker-mid",
    MARKER_START = "marker-start",
    MARKER_HEIGHT = "markerHeight",
    MARKER_UNITS = "markerUnits",
    MARKER_WIDTH = "markerWidth",
    MASK_CONTENT_UNITS = "maskContentUnits",
    MASK_UNITS = "maskUnits",
    MODE = "mode",
    NUM_OCTAVES = "numOctaves",
    OFFSET = "offset",
    OPACITY = "opacity",
    OPERATOR = "operator",
    ORDER = "order",
    ORIENT = "orient",
    ORIENTATION = "orientation",
    ORIGIN = "origin",
    OVERFLOW = "overflow",
    PAINT_ORDER = "paint-order",
    PATH_LENGTH = "pathLength",
    PATTERN_CONTENT_UNITS = "patternContentUnits",
    PATTERN_TRANSFORM = "patternTransform",
    PATTERN_UNITS = "patternUnits",
    POINTS = "points",
    POINTS_AT_X = "pointsAtX",
    POINTS_AT_Y = "pointsAtY",
    POINTS_AT_Z = "pointsAtZ",
    PRESERVE_ALPHA = "preserveAlpha",
    PRESERVE_ASPECT_RATIO = "preserveAspectRatio",
    PRIMITIVE_UNITS = "primitiveUnits",
    R = "r",
    RADIUS = "radius",
    REF_X = "refX",
    REF_Y = "refY",
    REPEAT_COUNT = "repeatCount",
    REPEAT_DUR = "repeatDur",
    REQUIRED_EXTENSIONS = "requiredExtensions",
    REQUIRED_FEATURES = "requiredFeatures",
    RESTART = "restart",
    RESULT = "result",
    ROTATE = "rotate",
    RX = "rx",
    RY = "ry",
    SCALE = "scale",
    SEED = "seed",
    SHAPE_RENDERING = "shape-rendering",
    SLOPE = "slope",
    SPECULAR_CONSTANT = "specularConstant",
    SPECULAR_EXPONENT = "specularExponent",
    SPREAD_METHOD = "spreadMethod",
    START_OFFSET = "startOffset",
    STD_DEVIATION = "stdDeviation",
    STITCH_TILES = "stitchTiles",
    STOP_COLOR = "stop-color",
    STOP_OPACITY = "stop-opacity",
    STROKE = "stroke",
    STROKE_DASHARRAY = "stroke-dasharray",
    STROKE_DASHOFFSET = "stroke-dashoffset",
    STROKE_LINECAP = "stroke-linecap",
    STROKE_LINEJOIN = "stroke-linejoin",
    STROKE_MITERLIMIT = "stroke-miterlimit",
    STROKE_OPACITY = "stroke-opacity",
    STROKE_WIDTH = "stroke-width",
    SURFACE_SCALE = "surfaceScale",
    SYSTEM_LANGUAGE = "systemLanguage",
    TABLE_VALUES = "tableValues",
    TARGET_X = "targetX",
    TARGET_Y = "targetY",
    TEXT_ANCHOR = "text-anchor",
    TEXT_DECORATION = "text-decoration",
    TEXT_RENDERING = "text-rendering",
    TEXT_LENGTH = "textLength",
    TO = "to",
    TRANSFORM = "transform",
    TRANSFORM_ORIGIN = "transform-origin",
    U1 = "u1",
    U2 = "u2",
    UNICODE = "unicode",
    UNICODE_BIDI = "unicode-bidi",
    VALUES = "values",
    VECTOR_EFFECT = "vector-effect",
    VERSION = "version",
    VERT_ADV_Y = "vert-adv-y",
    VERT_ORIGIN_X = "vert-origin-x",
    VERT_ORIGIN_Y = "vert-origin-y",
    VIEW_BOX = "viewBox",
    VIEW_TARGET = "viewTarget",
    VISIBILITY = "visibility",
    WORD_SPACING = "word-spacing",
    WRITING_MODE = "writing-mode",
    X = "x",
    X1 = "x1",
    X2 = "x2",
    X_CHANNEL_SELECTOR = "xChannelSelector",
    Y = "y",
    Y1 = "y1",
    Y2 = "y2",
    Y_CHANNEL_SELECTOR = "yChannelSelector",
    Z = "z",
    ZOOM_AND_PAN = "zoomAndPan",
    ACCENT = "accent",
    ACCENTUNDER = "accentunder",
    BEVELLED = "bevelled",
    CLOSE = "close",
    COLUMNALIGN = "columnalign",
    COLUMNLINES = "columnlines",
    COLUMNSPACING = "columnspacing",
    COLUMNSPAN = "columnspan",
    DENOMALIGN = "denomalign",
    DEPTH = "depth",
    DISPLAYSTYLE = "displaystyle",
    ENCODING = "encoding",
    FENCE = "fence",
    LARGEOP = "largeop",
    LENGTH = "length",
    LINETHICKNESS = "linethickness",
    LQUOTE = "lquote",
    LSPACE = "lspace",
    MATHBACKGROUND = "mathbackground",
    MATHCOLOR = "mathcolor",
    MATHSIZE = "mathsize",
    MATHVARIANT = "mathvariant",
    MAXSIZE = "maxsize",
    MINSIZE = "minsize",
    MOVABLELIMITS = "movablelimits",
    NOTATION = "notation",
    NUMALIGN = "numalign",
    ROWALIGN = "rowalign",
    ROWLINES = "rowlines",
    ROWSPACING = "rowspacing",
    RQUOTE = "rquote",
    RSPACE = "rspace",
    SCRIPTLEVEL = "scriptlevel",
    SCRIPTMINSIZE = "scriptminsize",
    SCRIPTSIZEMULTIPLIER = "scriptsizemultiplier",
    SELECTION = "selection",
    SEPARATOR = "separator",
    SEPARATORS = "separators",
    STRETCHY = "stretchy",
    SUBSCRIPTSHIFT = "subscriptshift",
    SUPSCRIPTSHIFT = "supscriptshift",
    SYMMETRIC = "symmetric",
    VOFFSET = "voffset",
    DEFINITION_URL = "definitionURL",
    XLINK = "xlink",
    XML = "xml",
    ACTUATE = "actuate",
    ARCROLE = "arcrole",
    SHOW = "show",
    SPACE = "space",
}

/// Number of static atoms; dynamic ids start here.
pub(crate) const STATIC_COUNT: usize = STATIC_NAMES.len();

const _: () = assert!(STATIC_COUNT < (1 << 16));

/// Slots in the static lookup table: a power of two, at least 4x the atoms.
const STATIC_SLOTS: usize = 4096;
const _: () = assert!(STATIC_SLOTS.is_power_of_two() && STATIC_SLOTS >= 4 * STATIC_COUNT);

/// FNV-1a over bytes: fast and good enough for short names.
#[derive(Default, Clone, Copy)]
pub(crate) struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut hash = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = hash;
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut hasher = Fnv::default();
    hasher.write(bytes);
    hasher.finish()
}

/// Open-addressing table from name text to static atom id (+1; 0 = empty).
fn static_table() -> &'static [u16] {
    static TABLE: OnceLock<Box<[u16]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut slots = vec![0u16; STATIC_SLOTS].into_boxed_slice();
        for (index, text) in STATIC_NAMES.iter().enumerate() {
            let mut slot = fnv(text.as_bytes()) as usize & (STATIC_SLOTS - 1);
            // Bounded: the table is at most a quarter full.
            for _ in 0..STATIC_SLOTS {
                if slots[slot] == 0 {
                    slots[slot] = (index + 1) as u16;
                    break;
                }
                slot = (slot + 1) & (STATIC_SLOTS - 1);
            }
        }
        slots
    })
}

/// Looks `text` up among the static atoms.
pub(crate) fn lookup_static(text: &str) -> Option<Name> {
    let table = static_table();
    let mut slot = fnv(text.as_bytes()) as usize & (STATIC_SLOTS - 1);
    for _ in 0..STATIC_SLOTS {
        let entry = table[slot];
        if entry == 0 {
            return None;
        }
        let index = usize::from(entry - 1);
        if STATIC_NAMES[index] == text {
            return Some(Name(index as u32));
        }
        slot = (slot + 1) & (STATIC_SLOTS - 1);
    }
    None
}

impl Name {
    /// Whether this is one of the static atoms (known to the policy).
    #[must_use]
    pub fn is_static(self) -> bool {
        (self.0 as usize) < STATIC_COUNT
    }
}

/// Interns the names of one document.
#[derive(Debug, Default, Clone)]
pub(crate) struct Interner {
    dynamic: Vec<Box<str>>,
    index: HashMap<Box<str>, u32, BuildHasherDefault<Fnv>>,
}

impl Interner {
    /// Returns the id of `text`, adding it when new.
    pub(crate) fn intern(&mut self, text: &str) -> Name {
        if let Some(name) = lookup_static(text) {
            return name;
        }
        if let Some(&id) = self.index.get(text) {
            return Name(id);
        }
        let id = (STATIC_COUNT + self.dynamic.len()) as u32;
        self.dynamic.push(text.into());
        self.index.insert(text.into(), id);
        Name(id)
    }

    /// The text of `name`.
    #[must_use]
    pub(crate) fn text(&self, name: Name) -> &str {
        let index = name.0 as usize;
        if index < STATIC_COUNT {
            STATIC_NAMES[index]
        } else {
            self.dynamic
                .get(index - STATIC_COUNT)
                .map_or("", |text| &**text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_atoms_round_trip() {
        for (index, text) in STATIC_NAMES.iter().enumerate() {
            assert_eq!(lookup_static(text), Some(Name(index as u32)), "{text}");
        }
        assert_eq!(lookup_static("not-an-atom"), None);
        assert_eq!(Name::DIV, lookup_static("div").unwrap_or(Name(0)));
        assert_eq!(
            STATIC_NAMES[Name::FOREIGN_OBJECT.0 as usize],
            "foreignObject"
        );
    }

    #[test]
    fn dynamic_names_are_stable() {
        let mut interner = Interner::default();
        let a = interner.intern("my-widget");
        let b = interner.intern("my-widget");
        assert_eq!(a, b);
        assert!(!a.is_static());
        assert_eq!(interner.text(a), "my-widget");
        assert_eq!(interner.intern("span"), Name::SPAN);
    }
}
