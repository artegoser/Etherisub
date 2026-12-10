use std::borrow::Cow;
use std::sync::Arc;

use super::{
    Cue, DEFAULT_CANVAS, Project, Property, Track, Value,
    formatting::{Change, MotionEffect},
    vector::{Geometry, Shape},
};

const PERCENT_CANVAS: [u32; 2] = [100, 100];

impl Project {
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
        self.scale_canvas(canvas, reference, 1.0);
        if self.rendering.reference_size.is_some() {
            Arc::make_mut(&mut self.rendering).reference_size = None;
        }
        self.canvas_from_video = true;
    }

    pub(crate) fn with_storage_canvas(&self) -> Cow<'_, Self> {
        if self.canvas_from_video && self.media.is_some() && self.canvas_size() != DEFAULT_CANVAS {
            let mut project = self.clone();
            project.resize_canvas(DEFAULT_CANVAS);
            Cow::Owned(project)
        } else {
            Cow::Borrowed(self)
        }
    }

    pub(crate) fn canvas_size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    pub(crate) fn resize_canvas(&mut self, canvas: [u32; 2]) {
        self.scale_canvas(canvas, None, 1.0);
    }

    pub(crate) fn encode_track_percentages(&mut self) {
        if self.rendering.reference_size.is_some() {
            self.fit_video_canvas(self.canvas_size());
        }
        self.use_relative_track_effects();
        self.scale_canvas(PERCENT_CANVAS, None, 100.0);
        // The track version implies that blur is relative to the canvas.
        Arc::make_mut(&mut self.rendering).scale_blur_with_canvas = false;
    }

    pub(crate) fn restore_track_percentages(&mut self) {
        [self.width, self.height] = PERCENT_CANVAS;
        self.use_relative_track_effects();
        self.scale_canvas(DEFAULT_CANVAS, None, 0.01);
    }

    fn use_relative_track_effects(&mut self) {
        let rendering = Arc::make_mut(&mut self.rendering);
        rendering.reference_size = None;
        rendering.scale_outline_and_shadow = None;
        rendering.scale_blur_with_canvas = true;
    }

    fn scale_canvas(&mut self, canvas: [u32; 2], reference: Option<[u32; 2]>, ratio_factor: f64) {
        if self.canvas_size() == canvas
            && reference.is_none_or(|size| size == canvas)
            && ratio_factor == 1.0
        {
            return;
        }
        let ratio = |from: [u32; 2]| {
            std::array::from_fn(|axis| f64::from(canvas[axis]) / f64::from(from[axis]))
        };
        let pixels = ratio(self.canvas_size());
        let layout = reference.map_or([1.0; 2], ratio);
        let scale = CanvasScale {
            pixels,
            border: if self.rendering.scale_outline_and_shadow.unwrap_or(true) {
                pixels
            } else {
                layout
            },
            layout,
            blur: if reference.is_none() && self.rendering.scale_blur_with_canvas {
                pixels[1]
            } else {
                (layout[0] * layout[1]).sqrt()
            },
            ratio_factor,
            materialize_defaults: ratio_factor == 1.0
                || (ratio_factor > 1.0 && self.canvas_size() != DEFAULT_CANVAS),
        };
        for cue in &mut self.cues {
            scale.cue(cue);
        }
        for style in self.styles.values_mut() {
            for (&property, value) in &mut style.values {
                scale.property(property, value, true);
            }
        }
        [self.width, self.height] = canvas;
    }
}

struct CanvasScale {
    pixels: [f64; 2],
    border: [f64; 2],
    layout: [f64; 2],
    blur: f64,
    ratio_factor: f64,
    materialize_defaults: bool,
}

impl CanvasScale {
    fn factor(&self, property: Property, text: bool) -> f64 {
        use Property::*;
        let aspect = if text {
            self.layout[0] / self.layout[1]
        } else {
            1.0
        };
        match property {
            Size => self.pixels[1],
            Spacing => self.pixels[0] / aspect,
            Outline | OutlineY | ShadowY => self.border[1],
            OutlineX | ShadowX => self.border[0],
            Blur => self.blur,
            ScaleX => aspect * self.ratio_factor,
            ShearX | ShearY => self.ratio_factor,
            property if property.is_percent() => self.ratio_factor,
            _ => 1.0,
        }
    }

    fn property(&self, property: Property, value: &mut Value, text: bool) {
        if let Value::Scalar(value) = value {
            *value *= self.factor(property, text);
        }
    }

    fn point(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        [x * self.pixels[0], y * self.pixels[1]]
    }

    fn cue(&self, cue: &mut Cue) {
        let text = cue.shape.is_none();
        if self.ratio_factor == 1.0
            && self.border[0] != self.border[1]
            && !cue.tracks.contains_key(&Property::OutlineX)
        {
            let outline = cue.track_mut(Property::Outline).clone();
            cue.tracks.insert(Property::OutlineX, outline);
        }
        for property in [Property::Size, Property::Outline] {
            if self.materialize_defaults && self.factor(property, text) != 1.0 {
                cue.track_mut(property);
            }
        }
        if text && self.layout[0] != self.layout[1] {
            cue.track_mut(Property::ScaleX);
        }
        for (&property, track) in &mut cue.tracks {
            scale_track(track, self.factor(property, text));
        }
        if self.ratio_factor != 1.0
            && let Some(placement) = &mut cue.original_placement
        {
            for track in placement.tracks.values_mut() {
                scale_track(track, self.ratio_factor);
            }
        }
        if let Some([left, right, vertical]) = &mut cue.layout.margins {
            *left *= self.pixels[0];
            *right *= self.pixels[0];
            *vertical *= self.pixels[1];
        }
        if let Some(shape) = &mut cue.shape {
            self.shape(shape, 1.0);
        }
        for block in &mut cue.layout.formatting {
            self.changes(&mut block.changes, text);
        }
        match &mut cue.layout.motion {
            Some(MotionEffect::Marquee {
                step_time,
                edge_fade,
                ..
            }) => {
                *step_time /= self.pixels[0];
                *edge_fade *= self.pixels[0];
            }
            Some(MotionEffect::Scroll {
                region,
                step_time,
                edge_fade,
                ..
            }) => {
                *region = region.map(|y| y * self.pixels[1]);
                *step_time /= self.pixels[1];
                *edge_fade *= self.pixels[1];
            }
            None => {}
        }
    }

    fn geometry(&self, path: &mut Geometry, precision: &mut u8, horizontal: f64) {
        path.map_points(|point| {
            let [x, y] = self.point(point);
            [x * horizontal, y]
        });
        if self.ratio_factor != 1.0 {
            return;
        }
        let units = 2.0_f64.powi(i32::from(*precision));
        if path.points().flatten().any(|value| {
            let scaled = value * units;
            (scaled - scaled.round()).abs() > 1e-8
        }) {
            *precision = (*precision).max(6);
        }
    }

    fn shape(&self, shape: &mut Shape, horizontal: f64) {
        shape.baseline *= self.pixels[1];
        self.geometry(&mut shape.path, &mut shape.precision, horizontal);
        for key in Arc::make_mut(&mut shape.keys) {
            self.geometry(&mut key.path, &mut shape.precision, horizontal);
        }
    }

    fn changes(&self, changes: &mut Vec<Change>, text: bool) {
        // A uniform ASS border sets both axes, including inside transitions.
        for index in (0..changes.len()).rev() {
            match &mut changes[index] {
                Change::Property { property, value }
                    if *property == Property::Outline
                        && self.ratio_factor == 1.0
                        && self.border[0] != self.border[1] =>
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
                Change::Position(point) | Change::Origin(point) => *point = self.point(*point),
                Change::Motion { start, end, .. } => {
                    *start = self.point(*start);
                    *end = self.point(*end);
                }
                Change::RectangleClip {
                    bounds: [left, top, right, bottom],
                    ..
                } => {
                    [*left, *top] = self.point([*left, *top]);
                    [*right, *bottom] = self.point([*right, *bottom]);
                }
                Change::Mask(mask) => self.geometry(&mut mask.path, &mut mask.precision, 1.0),
                Change::Graphic(shape) => self.shape(
                    shape,
                    self.ratio_factor / self.factor(Property::ScaleX, text),
                ),
                Change::Transition { target, .. } => self.changes(target, text),
                Change::FontSizeFactor(value) => *value *= self.ratio_factor,
                Change::OpacityEnvelope { values, .. } => {
                    *values = values.map(|value| value * self.ratio_factor);
                }
                _ => {}
            }
        }
    }
}

fn scale_track(track: &mut Track, factor: f64) {
    if factor == 1.0 {
        return;
    }
    let scale = |value: &mut Value| {
        if let Value::Scalar(value) = value {
            *value *= factor;
        }
    };
    scale(&mut track.value);
    track.offset *= factor;
    for key in &mut track.keys {
        scale(&mut key.value);
        if let Some(tangents) = &mut key.curve.tangents {
            *tangents = tangents.map(|value| value * factor);
        }
    }
}
