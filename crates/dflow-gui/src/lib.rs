mod canvas;

use canvas::{Edge, GraphCanvas, Node, Tone};
use dflow_core::analysis::SymbolChangeKind;
use dflow_core::comparison::{Comparison, LocalSelection};
use dflow_core::git::{CapturedSnapshot, SnapshotRole};
use dflow_core::graph::EdgeChangeKind;
use dflow_core::layout::{self, Layout};
use dflow_core::report::{AnalysisSession, FocusedGraph, FocusedNode};
use eframe::egui::{self, Color32, Key, RichText, Sense, Vec2};

struct Projection {
    focused: FocusedGraph,
    layout: Layout,
    canvas: GraphCanvas,
}

fn path(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn changes(node: &FocusedNode) -> String {
    if node.changes.is_empty() {
        "caller".into()
    } else {
        node.changes
            .iter()
            .map(|kind| kind_name(*kind))
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

fn kind_name(kind: SymbolChangeKind) -> &'static str {
    match kind {
        SymbolChangeKind::Added => "added",
        SymbolChangeKind::Modified => "modified",
        SymbolChangeKind::Deleted => "deleted",
    }
}

/// Box title and source location, read from the snapshot that still has the symbol.
fn describe(session: &AnalysisSession, provenance: &FocusedNode) -> (String, String) {
    let (graph, native) = if let Some(native) = &provenance.target {
        (&session.target_graph, native)
    } else {
        (
            &session.base_graph,
            provenance.base.as_ref().expect("focused node provenance"),
        )
    };

    let node = &graph.graph[graph.ids[native]];
    if let Some(symbol) = &node.symbol {
        (symbol.qualified_name.clone(), path(&symbol.source.path))
    } else {
        let module = node.module_path.as_deref().unwrap_or_default();
        (
            path(module.rsplit(|byte| *byte == b'/').next().unwrap_or(module)),
            path(module),
        )
    }
}

fn project(session: &AnalysisSession, depth: usize) -> Projection {
    let focused = session.focused_graph(depth);
    let layout = layout::build(&focused.impact);

    let nodes = layout
        .components
        .iter()
        .map(|component| {
            let mut kinds = Vec::new();

            for member in &component.members {
                for &kind in &focused.nodes[member].changes {
                    if !kinds.contains(&kind) {
                        kinds.push(kind);
                    }
                }
            }

            let tone = match kinds.as_slice() {
                [] => Tone::Caller,
                [SymbolChangeKind::Added] => Tone::Added,
                [SymbolChangeKind::Modified] => Tone::Modified,
                [SymbolChangeKind::Deleted] => Tone::Deleted,
                _ => Tone::Mixed,
            };

            let mut badge = if kinds.is_empty() {
                "caller".to_owned()
            } else {
                kinds
                    .iter()
                    .map(|kind| kind_name(*kind))
                    .collect::<Vec<_>>()
                    .join(" / ")
            };

            if component.cycle {
                badge.insert_str(0, "cycle · ");
            }

            let titles: Vec<_> = component
                .members
                .iter()
                .map(|member| describe(session, &focused.nodes[member]))
                .collect();

            // Changed calls inside a cycle have no route between boxes; list them in the
            // box like the terminal does.
            let lines = focused
                .edge_status
                .iter()
                .filter(|((caller, callee), _)| {
                    component.members.contains(caller) && component.members.contains(callee)
                })
                .map(|((caller, callee), status)| {
                    let title = |id: &String| describe(session, &focused.nodes[id]).0;
                    let (sign, role, tone) = match status {
                        EdgeChangeKind::Added => ("+", "target", Tone::Added),
                        EdgeChangeKind::Deleted => ("-", "base", Tone::Deleted),
                    };

                    (
                        format!("{sign} {} → {} [{role}]", title(caller), title(callee)),
                        tone,
                    )
                })
                .collect();

            Node {
                title: titles
                    .iter()
                    .map(|(title, _)| title.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                subtitle: titles[0].1.clone(),
                badge,
                lines,
                tone,
                column: component.column,
                cluster: component.cluster,
            }
        })
        .collect();

    let edges = layout
        .edges
        .iter()
        .map(|edge| Edge {
            from: edge.from,
            to: edge.to,
            port: edge.port,
            status: focused
                .edge_status
                .get(&(edge.caller.clone(), edge.callee.clone()))
                .copied(),
        })
        .collect();

    let mut canvas = GraphCanvas::new(nodes, edges);

    // Start on the first changed root, as the terminal does.
    canvas.select(focused.changed_roots.first().and_then(|root| {
        layout
            .components
            .iter()
            .position(|component| component.members.contains(root))
    }));

    Projection {
        focused,
        layout,
        canvas,
    }
}

fn snapshot_label(snapshot: &CapturedSnapshot) -> String {
    format!(
        "{:?} {} {}",
        snapshot.kind,
        snapshot.branch.as_deref().unwrap_or(""),
        snapshot
            .commit_id
            .map(|id| id.to_string())
            .unwrap_or_else(|| snapshot.content_id.clone())
    )
}

fn mode_label(mode: &Comparison) -> String {
    match mode {
        Comparison::Local(selection) => format!(
            "local {}",
            match selection {
                LocalSelection::Combined => "combined",
                LocalSelection::Staged => "staged",
                LocalSelection::Unstaged => "unstaged",
            }
        ),
        Comparison::Branch { base, target } => format!("branch {base} → {target}"),
    }
}

fn node_details(session: &AnalysisSession, focused: &FocusedGraph, id: &str) -> Vec<String> {
    let provenance = &focused.nodes[id];
    let mut lines = vec![format!("Status: {}", changes(provenance))];

    for change in &session.edge_comparison.changes {
        if change.caller_view != id && change.callee_view != id {
            continue;
        }

        let (role, pair) = if let Some(pair) = &change.before {
            (SnapshotRole::Base, pair)
        } else if let Some(pair) = &change.after {
            (SnapshotRole::Target, pair)
        } else {
            continue;
        };

        let graph = if role == SnapshotRole::Base {
            &session.base_graph
        } else {
            &session.target_graph
        };

        let location = graph
            .calls
            .iter()
            .find(|call| call.caller == pair.0 && call.target.as_deref() == Some(&pair.1))
            .map(|call| {
                format!(
                    " @ {}:{}",
                    path(&call.source.path),
                    call.source.range.start.line
                )
            })
            .unwrap_or_default();

        lines.push(format!(
            "Edge {:?} [{role:?}]: {} → {}{location}",
            change.kind, change.caller_view, change.callee_view
        ));
    }

    for (role, native) in [
        (SnapshotRole::Base, &provenance.base),
        (SnapshotRole::Target, &provenance.target),
    ] {
        let Some(native) = native else {
            continue;
        };

        let (graph, capture) = if role == SnapshotRole::Base {
            (&session.base_graph, &session.capture.pair.base)
        } else {
            (&session.target_graph, &session.capture.pair.target)
        };

        let node = &graph.graph[graph.ids[native]];
        lines.push(format!("\n{role:?}: {}", snapshot_label(capture)));

        if let Some(symbol) = &node.symbol {
            let range = symbol.source.range;

            lines.push(format!("{:?} {}", symbol.kind, symbol.qualified_name));
            lines.push(format!(
                "{}:{}:{}–{}:{}",
                path(&symbol.source.path),
                range.start.line,
                range.start.byte_column,
                range.end.line,
                range.end.byte_column
            ));

            if let Some(file) = capture.files.get(&symbol.source.path) {
                lines.push(format!("Captured source [{role:?}]:"));
                for (line, text) in String::from_utf8_lossy(&file.bytes)
                    .lines()
                    .enumerate()
                    .skip(range.start.line.saturating_sub(2))
                    .take(5)
                {
                    lines.push(format!("{:>4} {text}", line + 1));
                }
            }
        } else {
            lines.push(format!(
                "Module: {}",
                path(node.module_path.as_deref().unwrap_or_default())
            ));
        }

        let mut related = false;
        for call in &graph.calls {
            if call.caller != *native && call.target.as_deref() != Some(native) {
                continue;
            }

            related = true;
            let target = call
                .target
                .as_ref()
                .map(|target| {
                    let node = &graph.graph[graph.ids[target]];
                    node.symbol
                        .as_ref()
                        .map(|s| s.qualified_name.clone())
                        .unwrap_or_else(|| path(node.module_path.as_deref().unwrap_or_default()))
                })
                .unwrap_or_else(|| format!("unresolved ({:?})", call.reason));

            lines.push(format!(
                "{} {} → {target} @ {}:{}",
                if call.caller == *native {
                    "calls"
                } else {
                    "called by"
                },
                call.expression,
                path(&call.source.path),
                call.source.range.start.line
            ));
        }

        if !related {
            lines.push(format!("No call-site evidence [{role:?}]"));
        }
    }

    lines
}

fn swatch(ui: &mut egui::Ui, color: Color32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());

    ui.painter().rect_filled(rect, 2.0, color);
    ui.label(text);
}

struct App {
    session: AnalysisSession,
    mode_text: String,
    depth: usize,
    projection: Projection,
    details: Vec<String>,
    diagnostics: Vec<String>,
    base_label: String,
    target_label: String,
    complete: bool,
}

impl App {
    fn new(session: AnalysisSession, mode: Comparison, depth: usize) -> Self {
        let diagnostics = session.report(&mode, depth)["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|diagnostic| {
                format!(
                    "{}: {}",
                    diagnostic["category"].as_str().unwrap_or("diagnostic"),
                    diagnostic["message"].as_str().unwrap_or("")
                )
            })
            .collect();

        let projection = project(&session, depth);

        let mut app = Self {
            mode_text: mode_label(&mode),
            base_label: format!("Base: {}", snapshot_label(&session.capture.pair.base)),
            target_label: format!("Target: {}", snapshot_label(&session.capture.pair.target)),
            complete: session.complete(),
            session,
            depth,
            projection,
            details: Vec::new(),
            diagnostics,
        };
        app.refresh_details();
        app
    }

    fn change_depth(&mut self, depth: usize) {
        if depth == self.depth {
            return;
        }

        self.depth = depth;
        self.projection = project(&self.session, depth);
        self.refresh_details();
    }

    /// Details for every member of the selected box; cycles group several symbols.
    fn refresh_details(&mut self) {
        self.details.clear();

        let Some(selected) = self.projection.canvas.selected() else {
            return;
        };

        let members = &self.projection.layout.components[selected].members;
        for member in members {
            if members.len() > 1 {
                let (title, _) = describe(&self.session, &self.projection.focused.nodes[member]);
                self.details.push(format!("── {title} ──"));
            }

            self.details.extend(node_details(
                &self.session,
                &self.projection.focused,
                member,
            ));
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("DFlow");
            ui.label(self.mode_text.as_str());
            ui.separator();
            ui.label(format!("Depth {}", self.depth));
            if ui.button("−").clicked() {
                self.change_depth(self.depth.saturating_sub(1));
            }
            if ui.button("+").clicked() {
                self.change_depth(self.depth.saturating_add(1));
            }
            ui.separator();
            if self.complete {
                ui.label("Complete");
            } else {
                ui.colored_label(Tone::Modified.color(ui.visuals()), "Partial analysis");
            }
            ui.separator();
            ui.label(format!(
                "{} symbols · {} edge changes · {} nodes",
                self.projection.focused.changed_roots.len(),
                self.session.edge_comparison.changes.len(),
                self.projection.focused.nodes.len()
            ));
            ui.separator();
            if ui.button("Fit").clicked() {
                self.projection.canvas.request_fit();
            }
            if ui.button("Re-layout").clicked() {
                self.projection.canvas.request_layout();
            }
        });

        ui.horizontal(|ui| {
            ui.label(self.base_label.as_str());
            ui.separator();
            ui.label(self.target_label.as_str());
        });

        ui.horizontal(|ui| {
            let visuals = ui.visuals().clone();

            for (tone, text) in [
                (Tone::Added, "added"),
                (Tone::Modified, "modified"),
                (Tone::Deleted, "deleted"),
                (Tone::Mixed, "mixed"),
                (Tone::Caller, "caller"),
            ] {
                swatch(ui, tone.color(&visuals), text);
            }

            ui.separator();
            // Arrow glyphs exist only in the monospace default font.
            for (tone, text) in [
                (Tone::Added, "+→ added call"),
                (Tone::Deleted, "-→ removed call (dashed)"),
            ] {
                ui.label(RichText::new(text).monospace().color(tone.color(&visuals)));
            }

            ui.separator();
            ui.weak(
                "drag nodes · drag/scroll to pan · Ctrl+scroll or pinch to zoom · \
                 arrows/j/k select · F fit · R re-layout · +/- depth",
            );
        });

        for diagnostic in &self.diagnostics {
            ui.colored_label(Color32::YELLOW, diagnostic);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if ui.memory(|memory| memory.focused().is_none()) {
            // Command+plus/minus stay egui's UI zoom.
            let (deeper, shallower) = ui.input(|input| {
                let plain = !input.modifiers.command;
                (
                    plain && (input.key_pressed(Key::Plus) || input.key_pressed(Key::Equals)),
                    plain && input.key_pressed(Key::Minus),
                )
            });

            if deeper {
                self.change_depth(self.depth.saturating_add(1));
            } else if shallower {
                self.change_depth(self.depth.saturating_sub(1));
            }
        }

        egui::Panel::top("status").show(ui, |ui| self.header(ui));

        egui::Panel::right("details")
            .min_size(300.0)
            .show(ui, |ui| {
                ui.heading("Details");
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.details.is_empty() {
                        ui.label("Select a node to inspect captured source and call evidence.");
                    }

                    for line in &self.details {
                        ui.label(RichText::new(line).monospace());
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                if self.projection.layout.components.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label("No changed symbols or edges at this depth.");
                    });
                    return;
                }

                if self.projection.canvas.show(ui) {
                    self.refresh_details();
                }
            });
    }
}

pub fn run(
    session: AnalysisSession,
    mode: &Comparison,
    depth: usize,
) -> Result<bool, eframe::Error> {
    let complete = session.complete();
    let app = App::new(session, mode.clone(), depth);
    eframe::run_native(
        "DFlow graph",
        eframe::NativeOptions::default(),
        Box::new(move |_| Ok(Box::new(app))),
    )?;
    Ok(complete)
}
