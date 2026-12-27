//! Resource limits for untrusted models and images.

/// Upper bounds applied while parsing models and images and while
/// recognising a page. Every allocation driven by input data is checked
/// against one of these first, and exceeding one is an error, never a panic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest `.traineddata` file accepted, in bytes. Default: 256 MiB.
    pub model_bytes_max: u64,
    /// Deepest nesting of network layers. Defaults to 16 and is capped at 64.
    pub network_depth_max: u32,
    /// Most layers in the whole network. Default: 256.
    pub network_layers_max: u32,
    /// Widest layer input or output (features per timestep). Default: 16 384.
    pub layer_width_max: u32,
    /// Most weights in the whole network. Default: 64 Mi.
    pub weights_max: u64,
    /// Most characters in the character set. Default: 200 000.
    pub unicharset_size_max: u32,
    /// Largest image accepted, in pixels. Default: 256 Mi (16 384 squared).
    pub image_pixels_max: u64,
    /// Widest or tallest image accepted, in pixels. Default: 65 535.
    pub image_side_max: u32,
    /// Most text lines recognised on one page. Default: 20 000.
    pub lines_max: u32,
    /// Most connected components analysed on one page. Default: 4 Mi.
    pub components_max: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            model_bytes_max: 256 << 20,
            network_depth_max: 16,
            network_layers_max: 256,
            layer_width_max: 16_384,
            weights_max: 64 << 20,
            unicharset_size_max: 200_000,
            image_pixels_max: 256 << 20,
            image_side_max: 65_535,
            lines_max: 20_000,
            components_max: 4 << 20,
        }
    }
}
