use std::borrow::Cow;
use std::sync::Arc;

use super::{
    Cue, DEFAULT_CANVAS, Project, Property, Track, Value,
    formatting::Change,
    vector::{Geometry, Shape},
};

impl Project {
    pub(crate) fn new_cue(&self, id: u64, start: f64, end: f64, text: impl Into<String>) -> Cue {
        let mut cue = Cue::new(id, start, end, text);
        cue.apply_frame_defaults(
            self.height,
            self.rendering.scale_outline_and_shadow != Some(false),
        );
        cue
    }

    pub(crate) fn fit_video_canvas(&mut self, canvas: [u32; 2]) {
        if !canvas
            .into_iter()
            .all(|length| (1..=32768).contains(&length))
        {
            return;
        }
        let reference = self
            .rendering
            .reference_size
            .filter(|size| !size.contains(&0));
        self.scale_canvas(canvas, reference);
        if self.rendering.reference_size.is_some() {
            Arc::make_mut(&mut self.rendering).reference_size = None;
        }
        self.canvas_from_video = true;
    }

    pub(crate) fn with_storage_canvas(&self) -> Cow<'_, Self> {
        let mut project = Cow::Borrowed(self);
        if self.canvas_from_video && self.media.is_some() && self.canvas_size() != DEFAULT_CANVAS {
            project.to_mut().resize_canvas(DEFAULT_CANVAS);
        }
        if self.workspace.is_some() {
            let workspace = project.to_mut().workspace.as_mut().unwrap();
            for tab in &mut Arc::make_mut(workspace).others {
                if let Cow::Owned(scaled) = tab.with_storage_canvas() {
                    *tab = scaled;
                }
            }
        }
        project
    }

    pub(crate) fn canvas_size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    pub(crate) fn resize_canvas(&mut self, canvas: [u32; 2]) {
        self.scale_canvas(canvas, None);
    }

    fn scale_canvas(&mut self, canvas: [u32; 2], reference: Option<[u32; 2]>) {
        if self.canvas_size() == canvas && reference.is_none_or(|size| size == canvas) {
            return;
        }
        let ratio = |from: [u32; 2]| {
            std::array::from_fn(|axis| f64::from(canvas[axis]) / f64::from(from[axis]))
        };
        let pixels = ratio(self.canvas_size());
        let layout = reference.map_or([1.0; 2], ratio);
        let scale = CanvasScale {
            pixels,
            units: Units::Resize,
            border: if self.rendering.scale_outline_and_shadow.unwrap_or(true) {
                pixels
            } else {
                layout
            },
            layout,
            blur: if reference.is_none() {
                pixels[1]
            } else {
                (layout[0] * layout[1]).sqrt()
            },
        };
        self.apply_scale(scale);
        [self.width, self.height] = canvas;
    }

    /// ETHS distances are fractions of the frame. Converting units must never
    /// turn a uniform stroke into two independent properties or create keys.
    pub(crate) fn normalize_track(&mut self) {
        self.convert_track_units(Units::Normalize);
    }

    pub(crate) fn expand_track(&mut self) {
        self.convert_track_units(Units::Expand);
    }

    fn convert_track_units(&mut self, units: Units) {
        self.apply_scale(self.track_scale(units));
    }

    fn track_scale(&self, units: Units) -> CanvasScale {
        let pixels = self.canvas_size().map(f64::from);
        let border = if self.rendering.scale_outline_and_shadow == Some(false) {
            [1.; 2]
        } else {
            pixels
        };
        CanvasScale {
            pixels,
            border,
            layout: [1.; 2],
            blur: pixels[1],
            units,
        }
    }

    fn apply_scale(&mut self, scale: CanvasScale) {
        let canvas = self.canvas_size();
        for cue in &mut self.cues {
            scale.cue(cue, canvas);
        }
        for style in self.styles.values_mut() {
            scale.style(style);
        }
    }

    // A standalone style travels without its script's ScaledBorderAndShadow
    // flag. Both ends must use the same units even when their flags differ.
    fn portable_scale(&self, units: Units) -> CanvasScale {
        let mut scale = self.track_scale(units);
        scale.border = scale.pixels;
        scale
    }

    pub(crate) fn portable_style(
        &self,
        style: &super::track_tools::CueStyle,
    ) -> super::track_tools::CueStyle {
        let mut style = style.clone();
        self.portable_scale(Units::Normalize).style(&mut style);
        style
    }

    pub(crate) fn import_style(
        &mut self,
        name: &str,
        mut style: super::track_tools::CueStyle,
    ) -> Option<String> {
        self.portable_scale(Units::Expand).style(&mut style);
        self.insert_style_copy(name, style)
    }
}

impl Cue {
    // Implicit defaults have the same proportions as explicit defaults.
    fn apply_frame_defaults(&mut self, height: u32, scale_outline: bool) {
        if height == DEFAULT_CANVAS[1] {
            return;
        }
        let ratio = f64::from(height) / f64::from(DEFAULT_CANVAS[1]);
        for property in [Property::Size, Property::Outline] {
            if (property == Property::Size || scale_outline) && !self.tracks.contains_key(&property)
            {
                self.track_mut(property).scale(ratio);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Units {
    Resize,
    Normalize,
    Expand,
}

struct CanvasScale {
    units: Units,
    pixels: [f64; 2],
    border: [f64; 2],
    layout: [f64; 2],
    blur: f64,
}

impl CanvasScale {
    fn style(&self, style: &mut super::track_tools::CueStyle) {
        if let Some([l, r, v]) = &mut style.margins {
            *l = self.scaled(*l, self.pixels[0]);
            *r = self.scaled(*r, self.pixels[0]);
            *v = self.scaled(*v, self.pixels[1]);
        }
        for (&property, value) in &mut style.values {
            self.property(property, value, true);
        }
    }

    fn scaled(&self, n: f64, factor: f64) -> f64 {
        if self.units == Units::Normalize {
            n / factor
        } else {
            n * factor
        }
    }

    fn track(&self, track: &mut Track, property: Property, text: bool) {
        let factor = self.factor(property, text);
        track.map_scalar(|n| self.scaled(n, factor));
    }

    fn factor(&self, property: Property, text: bool) -> f64 {
        use Property::*;
        let aspect = if text {
            self.layout[0] / self.layout[1]
        } else {
            1.0
        };
        match property {
            Size | Feather => self.pixels[1],
            Spacing => self.pixels[0] / aspect,
            Outline | OutlineY | ShadowY => self.border[1],
            OutlineX | ShadowX => self.border[0],
            Blur => self.blur,
            ScaleX => aspect,
            _ => 1.0,
        }
    }

    fn property(&self, property: Property, value: &mut Value, text: bool) {
        if let Value::Scalar(value) = value {
            *value = self.scaled(*value, self.factor(property, text));
        }
    }

    fn point(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        [
            self.scaled(x, self.pixels[0]),
            self.scaled(y, self.pixels[1]),
        ]
    }

    // Imported scripts can request separate layout and drawing resolutions.
    // Native uniform outlines stay uniform even when the aspect ratio changes.
    fn stretch_border(&self) -> bool {
        self.layout[0] != self.layout[1] && self.border[0] != self.border[1]
    }

    fn cue(&self, cue: &mut Cue, canvas: [u32; 2]) {
        let materialize_defaults = match self.units {
            Units::Resize => true,
            Units::Normalize => canvas != DEFAULT_CANVAS,
            Units::Expand => false,
        };
        let text = cue.shape.is_none();
        if self.stretch_border() && !cue.tracks.contains_key(&Property::OutlineX) {
            let outline = cue.track_mut(Property::Outline).clone();
            cue.tracks.insert(Property::OutlineX, outline);
        }
        for property in [Property::Size, Property::Outline] {
            if materialize_defaults && self.factor(property, text) != 1.0 {
                cue.track_mut(property);
            }
        }
        if text && self.layout[0] != self.layout[1] {
            cue.track_mut(Property::ScaleX);
        }
        for (&property, track) in &mut cue.tracks {
            self.track(track, property, text);
        }
        if self.units == Units::Expand {
            cue.apply_frame_defaults(canvas[1], self.border == self.pixels);
        }
        if let Some([left, right, vertical]) = &mut cue.layout.margins {
            *left = self.scaled(*left, self.pixels[0]);
            *right = self.scaled(*right, self.pixels[0]);
            *vertical = self.scaled(*vertical, self.pixels[1]);
        }
        if let Some(shape) = &mut cue.shape {
            self.shape(shape, 1.0);
        }
        for block in &mut cue.layout.formatting {
            self.changes(&mut block.changes, text);
        }
    }

    fn geometry(&self, path: &mut Geometry, horizontal: f64) {
        path.map_points(|point| {
            let [x, y] = self.point(point);
            [x * horizontal, y]
        });
    }

    fn shape(&self, shape: &mut Shape, horizontal: f64) {
        shape.baseline = self.scaled(shape.baseline, self.pixels[1]);
        self.animated_path(&mut shape.geometry, horizontal);
    }

    fn animated_path(&self, path: &mut super::vector::AnimatedPath, horizontal: f64) {
        self.geometry(&mut path.path, horizontal);
        for key in Arc::make_mut(&mut path.keys) {
            self.geometry(&mut key.path, horizontal);
        }
    }

    fn changes(&self, changes: &mut Vec<Change>, text: bool) {
        // A uniform ASS border sets both axes, including inside transitions.
        for index in (0..changes.len()).rev() {
            match &mut changes[index] {
                Change::Property { property, value }
                    if *property == Property::Outline && self.stretch_border() =>
                {
                    let mut horizontal = *value;
                    self.property(Property::OutlineX, &mut horizontal, text);
                    self.property(Property::Outline, value, text);
                    *property = Property::OutlineY;
                    changes.insert(
                        index + 1,
                        Change::Property {
                            property: Property::OutlineX,
                            value: horizontal,
                        },
                    );
                }
                Change::Property { property, value } => self.property(*property, value, text),
                Change::Origin(point) => *point = self.point(*point),
                Change::Animated { property, track } => self.track(track, *property, text),
                Change::RectangleClip {
                    bounds: [left, top, right, bottom],
                    ..
                } => {
                    [*left, *top] = self.point([*left, *top]);
                    [*right, *bottom] = self.point([*right, *bottom]);
                }
                Change::Mask(mask) => {
                    self.animated_path(&mut mask.geometry, 1.0);
                }
                Change::Graphic(shape) => {
                    self.shape(shape, 1.0 / self.factor(Property::ScaleX, text))
                }
                _ => {}
            }
        }
    }
}

impl Track {
    pub(super) fn scale(&mut self, factor: f64) {
        self.map_scalar(|n| n * factor);
    }

    fn map_scalar(&mut self, map: impl Fn(f64) -> f64) {
        let scale = |value: &mut Value| {
            if let Value::Scalar(value) = value {
                *value = map(*value);
            }
        };
        scale(&mut self.value);
        for key in &mut self.keys {
            scale(&mut key.value);
            if let Some(tangents) = &mut key.curve.tangents {
                *tangents = tangents.map(&map);
            }
        }
    }
}
