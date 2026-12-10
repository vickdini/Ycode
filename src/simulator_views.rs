//! UIKit views drawn into Ycode's frames: Flutter platform views.
//!
//! Flutter's iOS engine shows a platform view (`UiKitView`) by putting the
//! plugin's `UIView` into the `FlutterView`'s own view hierarchy: each view
//! sits in a clipping view (`ChildClippingView`) whose frame is the view's
//! final bounding rect, inside a touch-intercepting view whose layer carries
//! the widget's transform. Flutter content above a platform view goes into
//! an overlay view (`FlutterOverlayView`, in a wrapper that clips it to the
//! overlay's rect) with its own surface. `-[FlutterPlatformViewsController
//! performSubmit:…]` submits the overlay surfaces in composition order, then
//! the background (the `FlutterView`'s own surface), and then orders the
//! subviews and commits the `CATransaction`.
//!
//! Ycode draws each surface from its display list (`SurfaceFrame::Submit`),
//! so while a platform view frame is being submitted it keeps the surfaces
//! as [`Layers`] instead of showing them. On the transaction's commit it
//! composes the frame as UIKit would show the hierarchy: the background,
//! then each of the `FlutterView`'s subviews in order, where a platform
//! view's subtree is drawn with [`ViewStyle`]s (frames, bounds, background
//! colours, alpha, hidden, corner radius, clipping, layer transforms) and
//! hosted content such as a web page, and an overlay wrapper shows the next
//! overlay surface. The last composition is kept so that a platform view
//! whose content changes on its own (a web page loading) can be shown again
//! without a new Flutter frame.
//!
//! Views draw their background colour, border, and hosted content; text in
//! `UILabel`s and `drawRect:` overrides are not drawn yet, and a clipping
//! view's mask (`FlutterClippingMaskView`) clips to the clipping view's
//! bounds rather than to the exact path.

use std::collections::BTreeMap;

use tiny_skia::{
    FillRule, IntSize, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform,
};

use crate::simulator_canvas::RenderedFrame;

/// A view's and its layer's drawing properties that Ycode keeps beside the
/// geometry (frames and bounds stay with the views themselves).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewStyle {
    pub background: Option<[f32; 4]>,
    pub alpha: f32,
    pub hidden: bool,
    /// `clipsToBounds`, or the layer's `masksToBounds`.
    pub clips: bool,
    /// A `maskView`; Ycode clips to the masked view's bounds.
    pub mask_view: u64,
    pub corner_radius: f64,
    pub border_width: f64,
    pub border_color: Option<[f32; 4]>,
    /// The layer's anchor point, in unit coordinates.
    pub anchor: [f64; 2],
    /// The layer's position once set explicitly; otherwise it follows the
    /// frame.
    pub position: Option<[f64; 2]>,
    /// The layer's transform as a 2D affine `[a, b, c, d, tx, ty]`: the
    /// view's `transform` or the layer's `CATransform3D` without depth.
    pub transform: [f64; 6],
    pub user_interaction: bool,
}

pub const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

impl Default for ViewStyle {
    fn default() -> Self {
        Self {
            background: None,
            alpha: 1.0,
            hidden: false,
            clips: false,
            mask_view: 0,
            corner_radius: 0.0,
            border_width: 0.0,
            border_color: None,
            anchor: [0.5, 0.5],
            position: None,
            transform: IDENTITY,
            user_interaction: true,
        }
    }
}

/// What Ycode reads from the view hierarchy to draw it.
pub trait ViewTree {
    fn children(&self, view: u64) -> Vec<u64>;
    /// The view's frame and bounds, in points.
    fn geometry(&self, view: u64) -> ([f64; 4], [f64; 4]);
    /// The view's background colour, when the view keeps it itself.
    fn background(&self, _view: u64) -> Option<[f32; 4]> {
        None
    }
    /// The name of the view's class, for guest classes.
    fn class_name(&self, view: u64) -> Option<String>;
    /// Hosted content (a web page) to draw over the view's bounds:
    /// premultiplied RGBA and its pixel size.
    fn content(&self, _view: u64) -> Option<(&[u8], u32, u32)> {
        None
    }
}

/// A view found under a point: the view and the point in its bounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub view: u64,
    pub x: f64,
    pub y: f64,
}

/// The surfaces of a frame with platform views.
#[derive(Clone)]
struct Composition {
    background: RenderedFrame,
    overlays: Vec<RenderedFrame>,
}

/// Platform view composition state.
#[derive(Default)]
pub struct PlatformViews {
    styles: BTreeMap<u64, ViewStyle>,
    /// Layers whose properties belong to a view.
    layer_views: BTreeMap<u64, u64>,
    /// The thread submitting a platform view frame, and the surfaces it has
    /// submitted so far.
    collecting: Option<(usize, Vec<RenderedFrame>)>,
    last: Option<Composition>,
    /// The views the last composition drew.
    drawn: std::collections::BTreeSet<u64>,
    /// Hosted content changed since the last composition.
    dirty: bool,
}

/// The answer to a drawing property message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StyleReply {
    /// The message only updated Ycode's copy; the caller handles it as before.
    Observed,
    Value(u64),
    /// A `CGFloat` in d0.
    Float(f64),
    /// A `float` in s0, such as a layer's opacity.
    Float32(f32),
    /// A `CGPoint` in d0 and d1.
    Pair(f64, f64),
    /// A new `UIColor` with these components.
    Color([f32; 4]),
    /// A `CGAffineTransform`, returned through x8.
    Affine([f64; 6]),
    /// A `CATransform3D`, returned through x8.
    Transform3D([f64; 16]),
}

/// A message's arguments for [`PlatformViews::style_message`].
pub struct StyleArgs<'a> {
    pub x: [u64; 8],
    pub d: [f64; 8],
    /// The low 32 bits of v0, for `float` arguments.
    pub s0: f32,
    /// The components of a `UIColor` or `CGColor` object.
    pub color: &'a dyn Fn(u64) -> Option<[f32; 4]>,
    /// Reads `len` bytes of guest memory.
    pub read: &'a dyn Fn(u64, usize) -> Option<Vec<u8>>,
}

fn doubles<const N: usize>(bytes: &[u8]) -> Option<[f64; N]> {
    let mut out = [0.0; N];
    for (index, value) in out.iter_mut().enumerate() {
        *value = f64::from_le_bytes(bytes.get(index * 8..index * 8 + 8)?.try_into().ok()?);
    }
    Some(out)
}

/// Selectors of `-[FlutterPlatformViewsController performSubmit:…]` in the
/// engine versions Ycode runs.
pub fn is_perform_submit(selector: &[u8]) -> bool {
    selector.starts_with(b"performSubmit:")
}

impl PlatformViews {
    /// Records that `layer` is `view`'s layer.
    pub fn set_layer(&mut self, view: u64, layer: u64) {
        self.layer_views.insert(layer, view);
    }

    /// The view whose layer `layer` is, or the layer itself for a free layer.
    pub fn layer_owner(&self, layer: u64) -> u64 {
        self.layer_views.get(&layer).copied().unwrap_or(layer)
    }

    /// Forgets a deallocated view or layer.
    pub fn forget(&mut self, object: u64) {
        self.styles.remove(&object);
        self.layer_views.remove(&object);
        self.layer_views.retain(|_, view| *view != object);
    }

    /// Keeps a view's or layer's drawing properties. `layer` says whether
    /// the receiver is a `CALayer`; `synthetic_view` whether it's one of
    /// Ycode's own `UIView`s, which keep their background colour object.
    /// Returns `None` for other selectors.
    pub fn style_message(
        &mut self,
        receiver: u64,
        layer: bool,
        synthetic_view: bool,
        selector: &[u8],
        args: &StyleArgs,
    ) -> Option<StyleReply> {
        let view = if layer {
            self.layer_owner(receiver)
        } else {
            receiver
        };
        let x = &args.x;
        let flag = x[2] & 0xff != 0;
        if selector.starts_with(b"set") {
            self.view_changed(view);
        }
        let style = self.styles.entry(view).or_default();
        let reply = match (layer, selector) {
            (false, b"setBackgroundColor:") => {
                style.background = (args.color)(x[2]);
                if synthetic_view {
                    StyleReply::Observed
                } else {
                    StyleReply::Value(0)
                }
            }
            (true, b"setBackgroundColor:") => {
                style.background = (args.color)(x[2]);
                StyleReply::Value(0)
            }
            (false, b"backgroundColor") if !synthetic_view => match style.background {
                Some(rgba) => StyleReply::Color(rgba),
                None => StyleReply::Value(0),
            },
            (false, b"setAlpha:") => {
                style.alpha = args.d[0] as f32;
                StyleReply::Value(0)
            }
            (false, b"alpha") => StyleReply::Float(f64::from(style.alpha)),
            (true, b"setOpacity:") => {
                style.alpha = args.s0;
                StyleReply::Value(0)
            }
            (true, b"opacity") => StyleReply::Float32(style.alpha),
            (_, b"setHidden:") => {
                style.hidden = flag;
                StyleReply::Value(0)
            }
            (_, b"isHidden") => StyleReply::Value(u64::from(style.hidden)),
            (false, b"setClipsToBounds:") | (true, b"setMasksToBounds:") => {
                style.clips = flag;
                StyleReply::Value(0)
            }
            (false, b"clipsToBounds") | (true, b"masksToBounds") => {
                StyleReply::Value(u64::from(style.clips))
            }
            (false, b"setMaskView:") => {
                style.mask_view = x[2];
                StyleReply::Value(0)
            }
            (false, b"maskView") => StyleReply::Value(style.mask_view),
            (false, b"setUserInteractionEnabled:") => {
                style.user_interaction = flag;
                StyleReply::Value(0)
            }
            (false, b"isUserInteractionEnabled") => {
                StyleReply::Value(u64::from(style.user_interaction))
            }
            (true, b"setCornerRadius:") => {
                style.corner_radius = args.d[0];
                StyleReply::Value(0)
            }
            (true, b"cornerRadius") => StyleReply::Float(style.corner_radius),
            (true, b"setBorderWidth:") => {
                style.border_width = args.d[0];
                StyleReply::Value(0)
            }
            (true, b"borderWidth") => StyleReply::Float(style.border_width),
            (true, b"setBorderColor:") => {
                style.border_color = (args.color)(x[2]);
                StyleReply::Value(0)
            }
            (true, b"setAnchorPoint:") => {
                style.anchor = [args.d[0], args.d[1]];
                StyleReply::Value(0)
            }
            (true, b"anchorPoint") => StyleReply::Pair(style.anchor[0], style.anchor[1]),
            (true, b"setPosition:") => {
                style.position = Some([args.d[0], args.d[1]]);
                StyleReply::Value(0)
            }
            (false, b"setTransform:") => {
                let [a, b, c, d, tx, ty] = doubles::<6>(&(args.read)(x[2], 48)?)?;
                style.transform = [a, b, c, d, tx, ty];
                StyleReply::Value(0)
            }
            (false, b"transform") => StyleReply::Affine(style.transform),
            (true, b"setTransform:") => {
                let m = doubles::<16>(&(args.read)(x[2], 128)?)?;
                // m11 m12 m13 m14 / m21 m22 … / m41 m42 m43 m44, row vectors.
                style.transform = [m[0], m[1], m[4], m[5], m[12], m[13]];
                StyleReply::Value(0)
            }
            (true, b"transform") => {
                let [a, b, c, d, tx, ty] = style.transform;
                let mut m = [0.0; 16];
                m[0] = a;
                m[1] = b;
                m[4] = c;
                m[5] = d;
                m[10] = 1.0;
                m[12] = tx;
                m[13] = ty;
                m[15] = 1.0;
                StyleReply::Transform3D(m)
            }
            (true, b"setAffineTransform:") => {
                style.transform = doubles::<6>(&(args.read)(x[2], 48)?)?;
                StyleReply::Value(0)
            }
            (true, b"affineTransform") => StyleReply::Affine(style.transform),
            _ => return None,
        };
        Some(reply)
    }

    /// A view's frame changed: its layer's position follows the frame again.
    pub fn frame_changed(&mut self, view: u64) {
        if let Some(style) = self.styles.get_mut(&view) {
            style.position = None;
        }
        self.view_changed(view);
    }

    /// Something about `view` that shows changed, such as its subviews: when
    /// the last composition drew it, it's drawn again.
    pub fn view_changed(&mut self, view: u64) {
        if self.drawn.contains(&view) {
            self.mark_dirty();
        }
    }

    /// Whether any thread is submitting a platform view frame.
    pub fn collecting(&self) -> bool {
        self.collecting.is_some()
    }

    /// `performSubmit:` began on `tid`: keep its surfaces until the commit.
    pub fn begin_submit(&mut self, tid: usize) {
        self.collecting = Some((tid, Vec::new()));
    }

    /// Whether a surface `tid` submits belongs to a platform view frame.
    pub fn collecting_on(&self, tid: usize) -> bool {
        self.collecting.as_ref().is_some_and(|(owner, _)| *owner == tid)
    }

    pub fn collect(&mut self, frame: RenderedFrame) {
        if let Some((_, frames)) = self.collecting.as_mut() {
            frames.push(frame);
        }
    }

    /// The transaction around `performSubmit:` committed on `tid`: the
    /// overlays came first and the background last. Returns false when no
    /// platform view frame was being submitted there.
    pub fn end_submit(&mut self, tid: usize) -> bool {
        if !self.collecting_on(tid) {
            return false;
        }
        let (_, mut frames) = self.collecting.take().unwrap();
        let Some(background) = frames.pop() else {
            return false;
        };
        self.last = Some(Composition {
            background,
            overlays: frames,
        });
        self.dirty = false;
        true
    }

    /// A frame without platform views replaced the composition.
    pub fn clear_composition(&mut self) {
        self.last = None;
        self.drawn.clear();
        self.dirty = false;
    }

    /// Hosted content changed; the next idle moment shows it again.
    pub fn mark_dirty(&mut self) {
        if self.last.is_some() {
            self.dirty = true;
        }
    }

    /// Whether the last composition needs drawing again.
    pub fn needs_recompose(&self) -> bool {
        self.dirty && self.last.is_some()
    }

    /// Draws the last platform view frame: the background, then the
    /// `FlutterView`'s subviews in order. `scale` is pixels per point.
    pub fn compose(
        &mut self,
        tree: &dyn ViewTree,
        flutter_view: u64,
        scale: f64,
        frame_number: u64,
    ) -> Option<RenderedFrame> {
        self.dirty = false;
        self.drawn.clear();
        let mut drawn = std::collections::BTreeSet::new();
        let composition = self.last.as_ref()?;
        if std::env::var_os("YCODE_TRACE_PLATFORM_VIEWS").is_some() {
            eprintln!(
                "[ycode-platform-views] compose: {} overlays\n{}",
                composition.overlays.len(),
                self.describe(tree, flutter_view, 0)
            );
        }
        let background = &composition.background;
        let mut pixmap = to_pixmap(background)?;
        let base = Transform::from_scale(scale as f32, scale as f32);
        let mut overlays = composition.overlays.iter();
        for child in tree.children(flutter_view) {
            if tree.class_name(child).as_deref() == Some("FlutterOverlayView") {
                let Some(overlay) = overlays.next() else {
                    continue;
                };
                if self.styles.get(&child).is_some_and(|style| style.hidden) {
                    continue;
                }
                let (frame, _) = tree.geometry(child);
                let clip = Rect::from_xywh(
                    (frame[0] * scale) as f32,
                    (frame[1] * scale) as f32,
                    (frame[2] * scale) as f32,
                    (frame[3] * scale) as f32,
                )
                .and_then(|rect| rect_mask(&pixmap, rect, Transform::identity(), 0.0, None));
                if let Some(source) = to_pixmap(overlay) {
                    pixmap.draw_pixmap(
                        0,
                        0,
                        source.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        clip.as_ref(),
                    );
                }
            } else {
                self.draw_view(tree, child, base, 1.0, None, &mut pixmap, &mut drawn, 0);
            }
        }
        let frame = from_pixmap(pixmap, background, frame_number);
        self.drawn = drawn;
        Some(frame)
    }

    /// The hierarchy under `view`, one view a line, for tracing.
    fn describe(&self, tree: &dyn ViewTree, view: u64, depth: usize) -> String {
        let (frame, bounds) = tree.geometry(view);
        let mut out = format!(
            "{:indent$}{view:#x} {} frame={frame:?} bounds={bounds:?} style={:?}\n",
            "",
            tree.class_name(view).unwrap_or_else(|| "UIView".into()),
            self.styles.get(&view),
            indent = depth * 2
        );
        if depth < 16 {
            for child in tree.children(view) {
                out.push_str(&self.describe(tree, child, depth + 1));
            }
        }
        out
    }

    /// The view's transform from its bounds' coordinates to its
    /// superview's.
    fn local_transform(&self, tree: &dyn ViewTree, view: u64) -> (Transform, [f64; 4]) {
        let (frame, bounds) = tree.geometry(view);
        let default = ViewStyle::default();
        let style = self.styles.get(&view).unwrap_or(&default);
        let size = [bounds[2], bounds[3]];
        let position = style.position.unwrap_or([
            frame[0] + style.anchor[0] * frame[2],
            frame[1] + style.anchor[1] * frame[3],
        ]);
        let [a, b, c, d, tx, ty] = style.transform;
        let transform = Transform::from_translate(position[0] as f32, position[1] as f32)
            .pre_concat(Transform::from_row(
                a as f32, b as f32, c as f32, d as f32, tx as f32, ty as f32,
            ))
            .pre_translate(
                (-style.anchor[0] * size[0]) as f32,
                (-style.anchor[1] * size[1]) as f32,
            );
        (transform, bounds)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_view(
        &self,
        tree: &dyn ViewTree,
        view: u64,
        parent: Transform,
        parent_alpha: f32,
        clip: Option<&Mask>,
        pixmap: &mut Pixmap,
        drawn: &mut std::collections::BTreeSet<u64>,
        depth: usize,
    ) {
        if depth > 64 {
            return;
        }
        drawn.insert(view);
        let default = ViewStyle::default();
        let style = self.styles.get(&view).unwrap_or(&default);
        let alpha = parent_alpha * style.alpha.clamp(0.0, 1.0);
        if style.hidden || alpha <= 0.0 {
            return;
        }
        let (local, bounds) = self.local_transform(tree, view);
        let transform = parent.pre_concat(local);
        let (width, height) = (bounds[2] as f32, bounds[3] as f32);
        let rect = Rect::from_xywh(0.0, 0.0, width, height);
        let radius = style.corner_radius.max(0.0) as f32;
        if let (Some(rect), Some(color)) = (rect, style.background.or_else(|| tree.background(view)))
        {
            fill_rect(pixmap, rect, radius, color, alpha, transform, clip);
        }
        // The masked area: the view's bounds when it clips, intersected
        // with what its superview allows.
        let own_clip = if style.clips || style.mask_view != 0 {
            rect.and_then(|rect| rect_mask(pixmap, rect, transform, radius, clip))
        } else {
            None
        };
        let child_clip = own_clip.as_ref().or(clip);
        if let (Some(rect), Some((pixels, content_width, content_height))) =
            (rect, tree.content(view))
            && let Some(size) = IntSize::from_wh(content_width, content_height)
            && let Some(source) = Pixmap::from_vec(pixels.to_vec(), size)
        {
            let scale = Transform::from_scale(
                rect.width() / content_width as f32,
                rect.height() / content_height as f32,
            );
            let content_clip = if radius > 0.0 {
                rect_mask(pixmap, rect, transform, radius, clip)
            } else {
                None
            };
            pixmap.draw_pixmap(
                0,
                0,
                source.as_ref(),
                &PixmapPaint {
                    opacity: alpha,
                    quality: tiny_skia::FilterQuality::Bilinear,
                    ..PixmapPaint::default()
                },
                transform.pre_concat(scale),
                content_clip.as_ref().or(clip),
            );
        }
        let children_transform =
            transform.pre_translate(-bounds[0] as f32, -bounds[1] as f32);
        for child in tree.children(view) {
            self.draw_view(
                tree,
                child,
                children_transform,
                alpha,
                child_clip,
                pixmap,
                drawn,
                depth + 1,
            );
        }
        if style.border_width > 0.0
            && let (Some(rect), Some(color)) = (rect, style.border_color)
            && let Some(path) = rounded_rect(rect, radius)
        {
            let mut paint = Paint::default();
            paint.set_color(skia_color(color, alpha));
            paint.anti_alias = true;
            let stroke = Stroke {
                width: style.border_width as f32 * 2.0,
                ..Stroke::default()
            };
            // UIKit draws borders inside the bounds: stroke twice as wide
            // and keep the inner half.
            let inner = rect_mask(pixmap, rect, transform, radius, clip);
            pixmap.stroke_path(&path, &paint, &stroke, transform, inner.as_ref());
        }
    }

    /// The deepest view under the point `(x, y)` (in the `FlutterView`'s
    /// coordinates) among its subviews that aren't overlays, with the
    /// point in that view's bounds. Hidden views, views with user
    /// interaction disabled, and views outside a clipping ancestor don't
    /// take touches.
    pub fn hit_test(&self, tree: &dyn ViewTree, flutter_view: u64, x: f64, y: f64) -> Option<Hit> {
        self.last.as_ref()?;
        let children = tree.children(flutter_view);
        for &child in children.iter().rev() {
            if tree.class_name(child).as_deref() == Some("FlutterOverlayView") {
                continue;
            }
            if let Some(hit) = self.hit_view(tree, child, Transform::identity(), x, y, 0) {
                return Some(hit);
            }
        }
        None
    }

    fn hit_view(
        &self,
        tree: &dyn ViewTree,
        view: u64,
        parent: Transform,
        x: f64,
        y: f64,
        depth: usize,
    ) -> Option<Hit> {
        if depth > 64 {
            return None;
        }
        let default = ViewStyle::default();
        let style = self.styles.get(&view).unwrap_or(&default);
        if style.hidden || style.alpha <= 0.01 || !style.user_interaction {
            return None;
        }
        let (local, bounds) = self.local_transform(tree, view);
        let transform = parent.pre_concat(local);
        let inverse = transform.invert()?;
        let mut point = tiny_skia::Point::from_xy(x as f32, y as f32);
        inverse.map_points(std::slice::from_mut(&mut point));
        let (px, py) = (f64::from(point.x), f64::from(point.y));
        let inside = px >= 0.0 && py >= 0.0 && px < bounds[2] && py < bounds[3];
        if !inside && (style.clips || style.mask_view != 0) {
            return None;
        }
        let children_transform = transform.pre_translate(-bounds[0] as f32, -bounds[1] as f32);
        for child in tree.children(view).into_iter().rev() {
            if let Some(hit) = self.hit_view(tree, child, children_transform, x, y, depth + 1) {
                return Some(hit);
            }
        }
        inside.then_some(Hit {
            view,
            x: px + bounds[0],
            y: py + bounds[1],
        })
    }
}

/// A subview's frame after its superview's bounds changed size from `old`
/// to `new`, by its `UIViewAutoresizing` mask: the difference goes to the
/// flexible margins and size along each axis, in proportion to their
/// current lengths (or evenly when those are all zero).
pub fn autoresized_frame(frame: [f64; 4], mask: u64, old: [f64; 2], new: [f64; 2]) -> [f64; 4] {
    let mut out = frame;
    for axis in 0..2 {
        let delta = new[axis] - old[axis];
        if delta == 0.0 {
            continue;
        }
        let shift = axis * 3;
        let flexible = [
            mask & (1 << shift) != 0,
            mask & (2 << shift) != 0,
            mask & (4 << shift) != 0,
        ];
        let lengths = [
            frame[axis],
            frame[axis + 2],
            old[axis] - frame[axis] - frame[axis + 2],
        ];
        let count = flexible.iter().filter(|&&flag| flag).count();
        if count == 0 {
            continue;
        }
        let total: f64 = (0..3).filter(|&i| flexible[i]).map(|i| lengths[i].max(0.0)).sum();
        let share = |i: usize| {
            if !flexible[i] {
                0.0
            } else if total > 0.0 {
                delta * lengths[i].max(0.0) / total
            } else {
                delta / count as f64
            }
        };
        out[axis] = frame[axis] + share(0);
        out[axis + 2] = (frame[axis + 2] + share(1)).max(0.0);
    }
    out
}

fn skia_color(color: [f32; 4], alpha: f32) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(
        color[0].clamp(0.0, 1.0),
        color[1].clamp(0.0, 1.0),
        color[2].clamp(0.0, 1.0),
        (color[3] * alpha).clamp(0.0, 1.0),
    )
    .unwrap_or(tiny_skia::Color::TRANSPARENT)
}

fn rounded_rect(rect: Rect, radius: f32) -> Option<tiny_skia::Path> {
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    if radius <= 0.0 {
        return Some(PathBuilder::from_rect(rect));
    }
    // Quarter circles with cubic Béziers.
    const K: f32 = 0.552_284_8;
    let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let k = radius * K;
    let mut path = PathBuilder::new();
    path.move_to(l + radius, t);
    path.line_to(r - radius, t);
    path.cubic_to(r - radius + k, t, r, t + radius - k, r, t + radius);
    path.line_to(r, b - radius);
    path.cubic_to(r, b - radius + k, r - radius + k, b, r - radius, b);
    path.line_to(l + radius, b);
    path.cubic_to(l + radius - k, b, l, b - radius + k, l, b - radius);
    path.line_to(l, t + radius);
    path.cubic_to(l, t + radius - k, l + radius - k, t, l + radius, t);
    path.close();
    path.finish()
}

/// Whether drawing `rect` needs anti-aliasing: square, unrotated edges on
/// whole pixels are exact without it, and anti-aliasing them would leave
/// seams where surfaces meet.
fn anti_alias(rect: Rect, radius: f32, transform: Transform) -> bool {
    let whole = |value: f32| (value - value.round()).abs() < 0.01;
    radius > 0.0
        || transform.has_skew()
        || rect.transform(transform).is_none_or(|mapped| {
            ![mapped.left(), mapped.top(), mapped.right(), mapped.bottom()]
                .into_iter()
                .all(whole)
        })
}

fn fill_rect(
    pixmap: &mut Pixmap,
    rect: Rect,
    radius: f32,
    color: [f32; 4],
    alpha: f32,
    transform: Transform,
    clip: Option<&Mask>,
) {
    let Some(path) = rounded_rect(rect, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(skia_color(color, alpha));
    paint.anti_alias = anti_alias(rect, radius, transform);
    pixmap.fill_path(&path, &paint, FillRule::Winding, transform, clip);
}

/// A mask of `rect` (rounded by `radius`) under `transform`, intersected
/// with `clip`.
fn rect_mask(
    pixmap: &Pixmap,
    rect: Rect,
    transform: Transform,
    radius: f32,
    clip: Option<&Mask>,
) -> Option<Mask> {
    let path = rounded_rect(rect, radius)?;
    let mut mask = Mask::new(pixmap.width(), pixmap.height())?;
    mask.fill_path(&path, FillRule::Winding, anti_alias(rect, radius, transform), transform);
    if let Some(clip) = clip {
        for (value, outer) in mask.data_mut().iter_mut().zip(clip.data()) {
            *value = ((u16::from(*value) * u16::from(*outer)) / 255) as u8;
        }
    }
    Some(mask)
}

/// A frame's straight RGBA as a premultiplied pixmap.
fn to_pixmap(frame: &RenderedFrame) -> Option<Pixmap> {
    let mut data = frame.pixels.clone();
    for pixel in data.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
    }
    Pixmap::from_vec(data, IntSize::from_wh(frame.width, frame.height)?)
}

fn from_pixmap(pixmap: Pixmap, like: &RenderedFrame, frame_number: u64) -> RenderedFrame {
    let mut pixels = pixmap.take();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha > 0 && alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    RenderedFrame {
        width: like.width,
        height: like.height,
        pixels,
        frame_number,
        draw_ops: like.draw_ops,
        text_glyphs: like.text_glyphs,
    }
}

/// Class selectors of `UIColor` that make a colour.
pub fn color_class_selector(selector: &[u8]) -> bool {
    class_color(selector, &[0.0; 8]).is_some()
}

/// The colour a `UIColor` class selector makes, from its float arguments.
pub fn class_color(selector: &[u8], d: &[f64; 8]) -> Option<[f32; 4]> {
    let rgba = |r: f64, g: f64, b: f64, a: f64| Some([r as f32, g as f32, b as f32, a as f32]);
    match selector {
        b"colorWithRed:green:blue:alpha:" | b"colorWithDisplayP3Red:green:blue:alpha:" => {
            rgba(d[0], d[1], d[2], d[3])
        }
        b"colorWithWhite:alpha:" => rgba(d[0], d[0], d[0], d[1]),
        b"colorWithHue:saturation:brightness:alpha:" => {
            let [r, g, b] = hsb(d[0], d[1], d[2]);
            rgba(r, g, b, d[3])
        }
        _ => named_color(selector),
    }
}

/// The colour an instance initializer gives, or `None` for other selectors.
pub fn init_color(selector: &[u8], d: &[f64; 8]) -> Option<[f32; 4]> {
    let class_selector: &[u8] = match selector {
        b"initWithRed:green:blue:alpha:" => b"colorWithRed:green:blue:alpha:",
        b"initWithDisplayP3Red:green:blue:alpha:" => b"colorWithDisplayP3Red:green:blue:alpha:",
        b"initWithWhite:alpha:" => b"colorWithWhite:alpha:",
        b"initWithHue:saturation:brightness:alpha:" => b"colorWithHue:saturation:brightness:alpha:",
        _ => return None,
    };
    class_color(class_selector, d)
}

fn hsb(hue: f64, saturation: f64, brightness: f64) -> [f64; 3] {
    let h = (hue.rem_euclid(1.0)) * 6.0;
    let c = brightness * saturation;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = brightness - c;
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

/// UIKit's fixed named colours, and the light-mode values of the system
/// colours apps use most.
fn named_color(selector: &[u8]) -> Option<[f32; 4]> {
    let rgb = |r: u8, g: u8, b: u8| {
        Some([f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0])
    };
    match selector {
        b"blackColor" | b"labelColor" => rgb(0, 0, 0),
        b"darkGrayColor" => rgb(85, 85, 85),
        b"lightGrayColor" => rgb(170, 170, 170),
        b"whiteColor" | b"systemBackgroundColor" | b"secondarySystemGroupedBackgroundColor" => {
            rgb(255, 255, 255)
        }
        b"grayColor" => rgb(128, 128, 128),
        b"redColor" => rgb(255, 0, 0),
        b"greenColor" => rgb(0, 255, 0),
        b"blueColor" => rgb(0, 0, 255),
        b"cyanColor" => rgb(0, 255, 255),
        b"yellowColor" => rgb(255, 255, 0),
        b"magentaColor" => rgb(255, 0, 255),
        b"orangeColor" => rgb(255, 128, 0),
        b"purpleColor" => rgb(128, 0, 128),
        b"brownColor" => rgb(153, 102, 51),
        b"clearColor" => Some([0.0; 4]),
        b"systemRedColor" => rgb(255, 59, 48),
        b"systemGreenColor" => rgb(52, 199, 89),
        b"systemBlueColor" | b"tintColor" | b"linkColor" => rgb(0, 122, 255),
        b"systemOrangeColor" => rgb(255, 149, 0),
        b"systemYellowColor" => rgb(255, 204, 0),
        b"systemPinkColor" => rgb(255, 45, 85),
        b"systemPurpleColor" => rgb(175, 82, 222),
        b"systemTealColor" => rgb(90, 200, 250),
        b"systemIndigoColor" => rgb(88, 86, 214),
        b"systemGrayColor" | b"secondaryLabelColor" => rgb(142, 142, 147),
        b"systemGroupedBackgroundColor" | b"secondarySystemBackgroundColor" => {
            rgb(242, 242, 247)
        }
        b"separatorColor" | b"opaqueSeparatorColor" => rgb(198, 198, 200),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flexible_size_takes_the_whole_change() {
        // UIViewAutoresizingFlexibleWidth | FlexibleHeight, from zero.
        let frame = autoresized_frame([0.0; 4], 2 | 16, [0.0, 0.0], [200.0, 150.0]);
        assert_eq!(frame, [0.0, 0.0, 200.0, 150.0]);
    }

    #[test]
    fn flexible_margins_share_the_change() {
        // FlexibleLeftMargin | FlexibleRightMargin: the view stays centred.
        let frame = autoresized_frame([40.0, 0.0, 20.0, 10.0], 1 | 4, [100.0, 10.0], [200.0, 10.0]);
        assert_eq!(frame, [90.0, 0.0, 20.0, 10.0]);
        // No flexible parts: nothing moves.
        let fixed = autoresized_frame([40.0, 0.0, 20.0, 10.0], 0, [100.0, 10.0], [200.0, 10.0]);
        assert_eq!(fixed, [40.0, 0.0, 20.0, 10.0]);
    }

    #[test]
    fn named_and_component_colours() {
        assert_eq!(class_color(b"redColor", &[0.0; 8]), Some([1.0, 0.0, 0.0, 1.0]));
        let mut d = [0.0; 8];
        d[..4].copy_from_slice(&[0.25, 0.5, 0.75, 1.0]);
        assert_eq!(
            init_color(b"initWithRed:green:blue:alpha:", &d),
            Some([0.25, 0.5, 0.75, 1.0])
        );
        assert!(color_class_selector(b"clearColor"));
        assert!(!color_class_selector(b"colorNamed:"));
    }
}
