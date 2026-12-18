//! Native call-graph canvas mirroring the terminal renderer: layered boxes, orthogonal
//! caller → callee routes with change colours, plus pan, zoom and draggable nodes.

use dflow_core::graph::EdgeChangeKind;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Key, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Vec2,
};

const TITLE_SIZE: f32 = 14.0;
const BODY_SIZE: f32 = 12.0;
const PADDING: Vec2 = Vec2::new(12.0, 8.0);
const SEPARATOR_GAP: f32 = 6.0;
const LINE_GAP: f32 = 2.0;
const CHIP_PADDING: Vec2 = Vec2::new(6.0, 2.0);
const MIN_WIDTH: f32 = 180.0;
const COLUMN_GAP: f32 = 96.0;
const ROW_GAP: f32 = 28.0;
const CLUSTER_GAP: f32 = 56.0;
const PORT_GAP: f32 = 14.0;
const STUB: f32 = 20.0;
const CLEARANCE: f32 = 12.0;
const BEND_RADIUS: f32 = 8.0;
const ARROW: Vec2 = Vec2::new(9.0, 4.5);
const NODE_RADIUS: f32 = 6.0;
const GRID: f32 = 24.0;
const MIN_ZOOM: f32 = 0.2;
const MAX_ZOOM: f32 = 3.0;
const FIT_MARGIN: f32 = 40.0;

/// Change classification shared by node boxes, in-box edge lines and the legend.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Added,
    Modified,
    Deleted,
    Mixed,
    Caller,
}

impl Tone {
    pub fn color(self, visuals: &egui::Visuals) -> Color32 {
        let dark = visuals.dark_mode;

        match self {
            Tone::Added if dark => Color32::from_rgb(72, 187, 120),
            Tone::Added => Color32::from_rgb(28, 128, 68),
            Tone::Modified if dark => Color32::from_rgb(226, 178, 58),
            Tone::Modified => Color32::from_rgb(166, 112, 0),
            Tone::Deleted if dark => Color32::from_rgb(229, 83, 83),
            Tone::Deleted => Color32::from_rgb(196, 44, 44),
            Tone::Mixed if dark => Color32::from_rgb(190, 112, 212),
            Tone::Mixed => Color32::from_rgb(140, 60, 168),
            Tone::Caller => visuals.text_color(),
        }
    }
}

pub struct Node {
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub lines: Vec<(String, Tone)>,
    pub tone: Tone,
    pub column: usize,
    pub cluster: usize,
}

pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub port: usize,
    pub status: Option<EdgeChangeKind>,
}

pub struct GraphCanvas {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    /// Node boxes in canvas units; dragging moves them independently of the auto layout.
    rects: Vec<Rect>,
    /// Rounded orthogonal edge polylines in canvas units, ending at the arrow base.
    routes: Vec<Vec<Pos2>>,
    /// Paint and hit-test order; the last node is on top.
    z_order: Vec<usize>,
    /// Keyboard traversal order, matching the terminal: cluster, then column.
    order: Vec<usize>,
    selected: Option<usize>,
    header_height: f32,
    body_height: f32,
    pan: Vec2,
    zoom: f32,
    needs_layout: bool,
    needs_fit: bool,
    routes_dirty: bool,
}

impl GraphCanvas {
    pub fn new(nodes: Vec<Node>, edges: Vec<Edge>) -> Self {
        let mut order: Vec<_> = (0..nodes.len()).collect();
        order.sort_by_key(|&id| (nodes[id].cluster, nodes[id].column, id));

        Self {
            rects: vec![Rect::NOTHING; nodes.len()],
            routes: vec![Vec::new(); edges.len()],
            z_order: (0..nodes.len()).collect(),
            order,
            nodes,
            edges,
            selected: None,
            header_height: 0.0,
            body_height: 0.0,
            pan: Vec2::ZERO,
            zoom: 1.0,
            needs_layout: true,
            needs_fit: true,
            routes_dirty: true,
        }
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn select(&mut self, node: Option<usize>) {
        self.selected = node;
    }

    pub fn request_fit(&mut self) {
        self.needs_fit = true;
    }

    /// Discard dragged positions and restore the layered layout.
    pub fn request_layout(&mut self) {
        self.needs_layout = true;
        self.needs_fit = true;
    }

    /// Draws the graph into all remaining space; returns whether the selection changed.
    pub fn show(&mut self, ui: &mut egui::Ui) -> bool {
        let (rect, background) =
            ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let previous = self.selected;

        if self.needs_layout {
            self.auto_layout(&painter);
        }

        if self.needs_fit {
            self.fit(rect);
        }

        let hovered = self.interact_nodes(ui, rect);
        self.interact_canvas(ui, rect, &background);

        if self.routes_dirty {
            self.route_edges();
        }

        let visuals = ui.visuals();
        painter.rect_filled(rect, 0.0, visuals.extreme_bg_color);
        self.paint_grid(&painter, rect, visuals);
        self.paint_edges(&painter, rect, visuals, hovered);

        for &id in &self.z_order {
            self.paint_node(&painter, rect, visuals, id, hovered == Some(id));
        }

        self.selected != previous
    }

    fn interact_nodes(&mut self, ui: &egui::Ui, rect: Rect) -> Option<usize> {
        let mut hovered = None;
        let mut raise = None;
        let mut dragging = false;

        for &id in &self.z_order {
            let screen = self.to_screen_rect(rect, self.rects[id]).intersect(rect);
            let response = ui.interact(
                screen,
                ui.id().with(("dflow-graph-node", id)),
                Sense::click_and_drag(),
            );

            if response.hovered() {
                hovered = Some(id);
            }

            if response.clicked() || response.drag_started() {
                self.selected = Some(id);
                raise = Some(id);
            }

            if response.dragged() {
                self.rects[id] = self.rects[id].translate(response.drag_delta() / self.zoom);
                self.routes_dirty = true;
                dragging = true;
            }
        }

        if let Some(id) = raise {
            self.z_order.retain(|&other| other != id);
            self.z_order.push(id);
        }

        if dragging {
            ui.set_cursor_icon(CursorIcon::Grabbing);
        } else if hovered.is_some() {
            ui.set_cursor_icon(CursorIcon::Grab);
        }

        hovered
    }

    fn interact_canvas(&mut self, ui: &egui::Ui, rect: Rect, background: &egui::Response) {
        if background.dragged() {
            self.pan += background.drag_delta();
            ui.set_cursor_icon(CursorIcon::Move);
        }

        if background.double_clicked() {
            self.fit(rect);
        } else if background.clicked() {
            self.selected = None;
        }

        if ui.rect_contains_pointer(rect) {
            let (zoom, scroll, pointer) = ui.input(|input| {
                (
                    input.zoom_delta(),
                    input.smooth_scroll_delta,
                    input.pointer.hover_pos(),
                )
            });

            if let Some(pointer) = pointer.filter(|_| zoom != 1.0) {
                self.zoom_at(rect, pointer, zoom);
            }

            self.pan += scroll;
        }

        if ui.memory(|memory| memory.focused().is_none()) {
            self.handle_keys(ui, rect);
        }
    }

    fn handle_keys(&mut self, ui: &egui::Ui, rect: Rect) {
        let (next, previous, fit, relayout, clear) = ui.input(|input| {
            let plain = !input.modifiers.command;
            let any = |keys: &[Key]| plain && keys.iter().any(|key| input.key_pressed(*key));
            (
                any(&[Key::ArrowDown, Key::ArrowRight, Key::J]),
                any(&[Key::ArrowUp, Key::ArrowLeft, Key::K]),
                any(&[Key::F]),
                any(&[Key::R]),
                any(&[Key::Escape]),
            )
        });

        if relayout {
            self.auto_layout(&ui.painter_at(rect));
            self.fit(rect);
        } else if fit {
            self.fit(rect);
        }

        if clear {
            self.selected = None;
        }

        if (next || previous) && !self.order.is_empty() {
            let at = self
                .selected
                .and_then(|id| self.order.iter().position(|&other| other == id));
            let at = match (at, next) {
                (None, _) => 0,
                (Some(at), true) => (at + 1).min(self.order.len() - 1),
                (Some(at), false) => at.saturating_sub(1),
            };
            let id = self.order[at];

            self.selected = Some(id);
            self.reveal(rect, id);
        }
    }

    fn auto_layout(&mut self, painter: &egui::Painter) {
        let measure = |text: &str, size: f32| {
            painter
                .layout_no_wrap(text.to_owned(), FontId::monospace(size), Color32::WHITE)
                .size()
        };

        self.body_height = measure("Wg", BODY_SIZE).y;
        let chip_height = self.body_height + 2.0 * CHIP_PADDING.y;
        self.header_height = measure("Wg", TITLE_SIZE).y.max(chip_height);

        let mut incoming = vec![0; self.nodes.len()];

        for edge in &self.edges {
            incoming[edge.to] = incoming[edge.to].max(edge.port + 1);
        }

        let sizes: Vec<Vec2> = self
            .nodes
            .iter()
            .zip(&incoming)
            .map(|(node, &incoming)| {
                let header = measure(&node.title, TITLE_SIZE).x
                    + 2.0 * PADDING.x
                    + measure(&node.badge, BODY_SIZE).x
                    + 2.0 * CHIP_PADDING.x;
                let body = std::iter::once(node.subtitle.as_str())
                    .chain(node.lines.iter().map(|(line, _)| line.as_str()))
                    .map(|line| measure(line, BODY_SIZE).x)
                    .fold(0.0, f32::max);
                let height = 2.0 * PADDING.y
                    + self.header_height
                    + 2.0 * SEPARATOR_GAP
                    + self.body_height
                    + node.lines.len() as f32 * (LINE_GAP + self.body_height);
                let ports =
                    self.header_center() + incoming.saturating_sub(1) as f32 * PORT_GAP + PADDING.y;

                Vec2::new(
                    header.max(body + 2.0 * PADDING.x).max(MIN_WIDTH),
                    height.max(ports),
                )
            })
            .collect();

        // Columns grow to their widest box and boxes stack per column, exactly like the
        // terminal placement; disconnected clusters stack below one another.
        let clusters = self
            .nodes
            .iter()
            .map(|node| node.cluster + 1)
            .max()
            .unwrap_or(0);
        let mut widths = vec![Vec::new(); clusters];

        for (node, size) in self.nodes.iter().zip(&sizes) {
            let columns = &mut widths[node.cluster];
            columns.resize(columns.len().max(node.column + 1), 0.0f32);
            columns[node.column] = columns[node.column].max(size.x);
        }

        let lefts: Vec<Vec<f32>> = widths
            .iter()
            .map(|columns| {
                columns
                    .iter()
                    .scan(0.0, |x, width| {
                        let at = *x;
                        *x += width + COLUMN_GAP;
                        Some(at)
                    })
                    .collect()
            })
            .collect();
        let mut tops: Vec<Vec<f32>> = widths
            .iter()
            .map(|columns| vec![0.0; columns.len()])
            .collect();

        for (id, (node, size)) in self.nodes.iter().zip(&sizes).enumerate() {
            let top = &mut tops[node.cluster][node.column];
            let min = Pos2::new(lefts[node.cluster][node.column], *top);

            self.rects[id] = Rect::from_min_size(min, *size);
            *top += size.y + ROW_GAP;
        }

        let mut origin = 0.0;
        let origins: Vec<f32> = tops
            .iter()
            .map(|columns| {
                let at = origin;
                origin += columns.iter().copied().fold(0.0, f32::max) + CLUSTER_GAP;
                at
            })
            .collect();

        for (rect, node) in self.rects.iter_mut().zip(&self.nodes) {
            *rect = rect.translate(Vec2::new(0.0, origins[node.cluster]));
        }

        self.needs_layout = false;
        self.routes_dirty = true;
    }

    fn header_center(&self) -> f32 {
        PADDING.y + self.header_height / 2.0
    }

    fn route_edges(&mut self) {
        for (route, edge) in self.routes.iter_mut().zip(&self.edges) {
            let source = self.rects[edge.from];
            let target = self.rects[edge.to];
            let start = Pos2::new(
                source.right(),
                source.top() + PADDING.y + self.header_height / 2.0,
            );
            let end_y =
                (target.top() + PADDING.y + self.header_height / 2.0 + edge.port as f32 * PORT_GAP)
                    .min(target.bottom() - PADDING.y);
            let end = Pos2::new(target.left() - ARROW.x, end_y);
            let lane = start.x + STUB;
            let stem = end.x - STUB;
            let row = clear_row(&self.rects, lane, stem, start.y, end.y);

            *route = rounded(
                &[
                    start,
                    Pos2::new(lane, start.y),
                    Pos2::new(lane, row),
                    Pos2::new(stem, row),
                    Pos2::new(stem, end.y),
                    end,
                ],
                BEND_RADIUS,
            );
        }

        self.routes_dirty = false;
    }

    fn fit(&mut self, rect: Rect) {
        let bounds = self
            .rects
            .iter()
            .fold(Rect::NOTHING, |all, node| all.union(*node));

        if bounds.is_positive() {
            let available = rect.shrink(FIT_MARGIN).size().max(Vec2::splat(1.0));

            self.zoom = (available.x / bounds.width())
                .min(available.y / bounds.height())
                .clamp(MIN_ZOOM, 1.0);
            self.pan = rect.size() / 2.0 - bounds.center().to_vec2() * self.zoom;
        }

        self.needs_fit = false;
    }

    fn zoom_at(&mut self, rect: Rect, anchor: Pos2, factor: f32) {
        let zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let canvas = (anchor - rect.min - self.pan) / self.zoom;

        self.pan = anchor - rect.min - canvas * zoom;
        self.zoom = zoom;
    }

    /// Pans a keyboard-selected node to the centre when it is not fully visible.
    fn reveal(&mut self, rect: Rect, id: usize) {
        let screen = self.to_screen_rect(rect, self.rects[id]);

        if !rect.contains_rect(screen) {
            self.pan += rect.center() - screen.center();
        }
    }

    fn to_screen(&self, rect: Rect, point: Pos2) -> Pos2 {
        rect.min + self.pan + point.to_vec2() * self.zoom
    }

    fn to_screen_rect(&self, rect: Rect, node: Rect) -> Rect {
        Rect::from_min_size(self.to_screen(rect, node.min), node.size() * self.zoom)
    }

    fn paint_grid(&self, painter: &egui::Painter, rect: Rect, visuals: &egui::Visuals) {
        let spacing = GRID * self.zoom;

        if spacing < 10.0 {
            return;
        }

        let color = visuals.weak_text_color().gamma_multiply(0.35);
        let offset = Vec2::new(
            self.pan.x.rem_euclid(spacing),
            self.pan.y.rem_euclid(spacing),
        );
        let mut y = rect.top() + offset.y;

        while y < rect.bottom() {
            let mut x = rect.left() + offset.x;
            while x < rect.right() {
                painter.circle_filled(Pos2::new(x, y), 1.0, color);
                x += spacing;
            }
            y += spacing;
        }
    }

    fn paint_edges(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        visuals: &egui::Visuals,
        hovered: Option<usize>,
    ) {
        let focus = self.selected.or(hovered);
        let incident = |edge: &Edge| focus.is_some_and(|id| edge.from == id || edge.to == id);

        // Neutral routes first, then changed ones, then those touching the focused node,
        // so status colours are never hidden beneath shared neutral segments.
        let rank = |edge: &Edge| {
            if incident(edge) {
                2
            } else {
                usize::from(edge.status.is_some())
            }
        };

        for pass in 0..3 {
            for (edge, route) in self.edges.iter().zip(&self.routes) {
                if rank(edge) != pass || route.len() < 2 {
                    continue;
                }

                let mut color = match edge.status {
                    Some(EdgeChangeKind::Added) => Tone::Added.color(visuals),
                    Some(EdgeChangeKind::Deleted) => Tone::Deleted.color(visuals),
                    None => visuals.weak_text_color(),
                };

                if focus.is_some() && pass < 2 {
                    color = color.gamma_multiply(0.45);
                }

                let width = if pass == 2 { 2.5 } else { 1.5 } * self.zoom.max(0.5);
                let stroke = Stroke::new(width, color);
                let points: Vec<Pos2> = route
                    .iter()
                    .map(|&point| self.to_screen(rect, point))
                    .collect();
                let end = *points.last().unwrap();

                if edge.status == Some(EdgeChangeKind::Deleted) {
                    painter.extend(Shape::dashed_line(
                        &points,
                        stroke,
                        6.0 * self.zoom,
                        4.0 * self.zoom,
                    ));
                } else {
                    painter.add(Shape::line(points, stroke));
                }

                let arrow = ARROW * self.zoom;
                painter.add(Shape::convex_polygon(
                    vec![
                        end + Vec2::new(arrow.x, 0.0),
                        end + Vec2::new(0.0, -arrow.y),
                        end + Vec2::new(0.0, arrow.y),
                    ],
                    color,
                    Stroke::NONE,
                ));

                if let Some(status) = edge.status.filter(|_| self.zoom >= 0.45) {
                    painter.text(
                        end - Vec2::new(2.0, 2.0) * self.zoom,
                        Align2::RIGHT_BOTTOM,
                        if status == EdgeChangeKind::Added {
                            "+"
                        } else {
                            "−"
                        },
                        FontId::monospace(BODY_SIZE * self.zoom),
                        color,
                    );
                }
            }
        }
    }

    fn paint_node(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        visuals: &egui::Visuals,
        id: usize,
        hovered: bool,
    ) {
        let node = &self.nodes[id];
        let zoom = self.zoom;
        let screen = self.to_screen_rect(rect, self.rects[id]);

        if !screen.intersects(rect) {
            return;
        }

        let selected = self.selected == Some(id);
        let accent = node.tone.color(visuals);
        let radius = NODE_RADIUS * zoom;
        let header_bottom = screen.top() + (PADDING.y + self.header_height + SEPARATOR_GAP) * zoom;
        let corner = radius.round().clamp(0.0, 255.0) as u8;

        painter.rect_filled(
            screen.translate(Vec2::new(0.0, 3.0 * zoom)),
            radius,
            Color32::from_black_alpha(if visuals.dark_mode { 90 } else { 30 }),
        );

        if selected {
            painter.rect_filled(
                screen.expand(4.0 * zoom),
                radius + 4.0 * zoom,
                accent.gamma_multiply(0.25),
            );
        }

        painter.rect_filled(screen, radius, visuals.window_fill);
        painter.rect_filled(
            Rect::from_min_max(screen.min, Pos2::new(screen.right(), header_bottom)),
            CornerRadius {
                nw: corner,
                ne: corner,
                sw: 0,
                se: 0,
            },
            accent.gamma_multiply(0.14),
        );
        painter.line_segment(
            [
                Pos2::new(screen.left(), header_bottom),
                Pos2::new(screen.right(), header_bottom),
            ],
            Stroke::new(1.0, accent.gamma_multiply(0.5)),
        );

        let border = if selected {
            2.5
        } else if hovered {
            2.0
        } else {
            1.2
        };
        painter.rect_stroke(
            screen,
            radius,
            Stroke::new(border, accent),
            StrokeKind::Inside,
        );

        if zoom < 0.3 {
            return;
        }

        let title_color = if node.tone == Tone::Caller {
            visuals.strong_text_color()
        } else {
            accent
        };
        let header_center = screen.top() + self.header_center() * zoom;
        painter.text(
            Pos2::new(screen.left() + PADDING.x * zoom, header_center),
            Align2::LEFT_CENTER,
            &node.title,
            FontId::monospace(TITLE_SIZE * zoom),
            title_color,
        );

        if zoom < 0.45 {
            return;
        }

        let chip_font = FontId::monospace(BODY_SIZE * zoom);
        let chip = painter.layout_no_wrap(node.badge.clone(), chip_font.clone(), accent);
        let chip_rect = Rect::from_center_size(
            Pos2::new(
                screen.right() - PADDING.x * zoom - chip.size().x / 2.0 - CHIP_PADDING.x * zoom,
                header_center,
            ),
            chip.size() + 2.0 * CHIP_PADDING * zoom,
        );
        painter.rect_filled(
            chip_rect,
            chip_rect.height() / 2.0,
            accent.gamma_multiply(0.2),
        );
        painter.galley(chip_rect.center() - chip.size() / 2.0, chip, accent);

        let left = screen.left() + PADDING.x * zoom;
        let mut y = header_bottom + SEPARATOR_GAP * zoom;
        painter.text(
            Pos2::new(left, y),
            Align2::LEFT_TOP,
            &node.subtitle,
            chip_font.clone(),
            visuals.weak_text_color(),
        );

        for (line, tone) in &node.lines {
            y += (self.body_height + LINE_GAP) * zoom;
            painter.text(
                Pos2::new(left, y),
                Align2::LEFT_TOP,
                line,
                chip_font.clone(),
                tone.color(visuals),
            );
        }
    }
}

/// Picks the horizontal row for the middle segment of an orthogonal route, mirroring the
/// terminal router: only box boundaries can change whether a row is clear, so try the
/// direct rows and just outside every box, preferring the shortest detour and the target row.
fn clear_row(rects: &[Rect], lane: f32, stem: f32, from: f32, to: f32) -> f32 {
    let clear = |a: Pos2, b: Pos2| {
        let segment = Rect::from_two_pos(a, b);
        rects.iter().all(|node| {
            let node = node.expand(CLEARANCE / 2.0);
            segment.max.x <= node.min.x
                || segment.min.x >= node.max.x
                || segment.max.y <= node.min.y
                || segment.min.y >= node.max.y
        })
    };

    [to, from]
        .into_iter()
        .chain(
            rects
                .iter()
                .flat_map(|node| [node.top() - CLEARANCE, node.bottom() + CLEARANCE]),
        )
        .filter(|&row| {
            clear(Pos2::new(lane, from), Pos2::new(lane, row))
                && clear(Pos2::new(lane, row), Pos2::new(stem, row))
                && clear(Pos2::new(stem, row), Pos2::new(stem, to))
        })
        .map(|row| ((from - row).abs() + (to - row).abs(), row != to, row))
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map_or(to, |(_, _, row)| row)
}

/// Removes duplicate and collinear vertices, then rounds each remaining bend.
fn rounded(points: &[Pos2], radius: f32) -> Vec<Pos2> {
    let mut corners: Vec<Pos2> = Vec::with_capacity(points.len());

    for &point in points {
        if corners.last() != Some(&point) {
            corners.push(point);
        }
    }

    let mut at = 1;
    while at + 1 < corners.len() {
        let (a, b, c) = (corners[at - 1], corners[at], corners[at + 1]);
        if (a.x == b.x && b.x == c.x) || (a.y == b.y && b.y == c.y) {
            corners.remove(at);
        } else {
            at += 1;
        }
    }

    let Some((&last, inner)) = corners.split_last() else {
        return corners;
    };
    let mut path = Vec::with_capacity(corners.len() * 6);
    path.push(corners[0]);

    for window in corners.windows(3) {
        let [a, b, c] = [window[0], window[1], window[2]];
        let r = radius.min(a.distance(b) / 2.0).min(b.distance(c) / 2.0);
        let enter = b + (a - b).normalized() * r;
        let leave = b + (c - b).normalized() * r;

        for step in 0..=4 {
            let t = step as f32 / 4.0;
            let u = 1.0 - t;
            path.push(
                (enter.to_vec2() * (u * u)
                    + b.to_vec2() * (2.0 * u * t)
                    + leave.to_vec2() * (t * t))
                    .to_pos2(),
            );
        }
    }

    if !inner.is_empty() {
        path.push(last);
    }

    path
}
