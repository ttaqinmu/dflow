mod canvas;

use canvas::{Edge, GraphCanvas, Node, Tone};
use dflow_core::analysis::SymbolChangeKind;
use dflow_core::comparison::Comparison;
use dflow_core::details;
use dflow_core::graph::EdgeChangeKind;
use dflow_core::layout::{self, Layout};
use dflow_core::report::{AnalysisSession, FocusedGraph};
use eframe::egui::{self, Key, RichText};
use std::io::{self, Write};

struct Projection {
    focused: FocusedGraph,
    layout: Layout,
    canvas: GraphCanvas,
}

/// Contents of the node details modal.
struct Details {
    title: String,
    lines: Vec<String>,
}

/// The terminal's expanded details for every member of a box, then the diagnostics once.
fn node_details(session: &AnalysisSession, projection: &Projection, box_id: usize) -> Details {
    let focused = &projection.focused;
    let component = &projection.layout.components[box_id];
    let mut lines = Vec::new();

    for member in &component.members {
        if component.members.len() > 1 {
            lines.push(format!(
                "── {} ──",
                session.box_title(&focused.nodes[member])
            ));
        }

        lines.extend(details::node(
            session,
            &focused.nodes,
            &focused.edges,
            member,
            component,
        ));
    }

    lines.extend(details::diagnostics(session));

    Details {
        title: projection.canvas.title(box_id).to_owned(),
        lines,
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

            let title = component
                .members
                .iter()
                .map(|member| session.box_title(&focused.nodes[member]))
                .collect::<Vec<_>>()
                .join(", ");

            let (_, first) = session.native(&focused.nodes[&component.members[0]]);
            let subtitle = first
                .symbol
                .as_ref()
                .map(|symbol| symbol.source.path.as_slice())
                .or(first.module_path.as_deref())
                .unwrap_or_default();

            // Changed calls inside a cycle have no route between boxes; list them in the
            // box like the terminal does.
            let lines = focused
                .edge_status
                .iter()
                .filter(|((caller, callee), _)| {
                    component.members.contains(caller) && component.members.contains(callee)
                })
                .map(|((caller, callee), status)| {
                    let label = |id: &String| {
                        session
                            .file_label(&focused.nodes[id])
                            .unwrap_or_else(|| id.clone())
                    };
                    let (sign, role, tone) = match status {
                        EdgeChangeKind::Added => ("+", "target", Tone::Added),
                        EdgeChangeKind::Deleted => ("-", "base", Tone::Deleted),
                    };

                    (
                        format!("{sign} {} -> {} [{role}]", label(caller), label(callee)),
                        tone,
                    )
                })
                .collect();

            Node {
                title,
                subtitle: String::from_utf8_lossy(subtitle).into_owned(),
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

struct App {
    session: AnalysisSession,
    depth: usize,
    projection: Projection,
    details: Option<Details>,
}

impl App {
    fn new(session: AnalysisSession, depth: usize) -> Self {
        Self {
            projection: project(&session, depth),
            session,
            depth,
            details: None,
        }
    }

    fn change_depth(&mut self, depth: usize) {
        if depth == self.depth {
            return;
        }

        self.depth = depth;
        self.projection = project(&self.session, depth);
    }

    fn details_modal(&mut self, ui: &egui::Ui) {
        let Some(details) = &self.details else {
            return;
        };

        let limit = ui.ctx().content_rect().size() * 0.8;
        let modal = egui::Modal::new(egui::Id::new("dflow-node-details")).show(ui.ctx(), |ui| {
            ui.set_max_size(limit);
            ui.horizontal(|ui| {
                ui.heading(details.title.as_str());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        ui.close();
                    }
                });
            });
            ui.separator();

            egui::ScrollArea::both()
                .max_height(limit.y - 60.0)
                .show(ui, |ui| {
                    for line in &details.lines {
                        ui.add(egui::Label::new(RichText::new(line).monospace()).extend());
                    }
                });
        });

        if modal.should_close() {
            self.details = None;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if self.details.is_none() && ui.memory(|memory| memory.focused().is_none()) {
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

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                if self.projection.layout.components.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label("No changed symbols or edges at this depth.");
                    });
                    return;
                }

                if let Some(box_id) = self.projection.canvas.show(ui) {
                    self.details = Some(node_details(&self.session, &self.projection, box_id));
                }
            });

        self.details_modal(ui);
    }
}

/// Writes one `category: message` line per report diagnostic.
fn print_diagnostics(session: &AnalysisSession, mode: &Comparison, depth: usize) -> io::Result<()> {
    let report = session.report(mode, depth);
    let mut output = io::stdout().lock();

    for diagnostic in report["diagnostics"].as_array().unwrap() {
        writeln!(
            output,
            "{}: {}",
            diagnostic["category"].as_str().unwrap_or("diagnostic"),
            diagnostic["message"].as_str().unwrap_or("")
        )?;
    }

    output.flush()
}

pub fn run(
    session: AnalysisSession,
    mode: &Comparison,
    depth: usize,
) -> Result<bool, eframe::Error> {
    // The window is the primary output; an unwritable stdout must not prevent it.
    if let Err(error) = print_diagnostics(&session, mode, depth) {
        eprintln!("cannot write diagnostics: {error}");
    }

    let complete = session.complete();
    let app = App::new(session, depth);
    eframe::run_native(
        "DFlow graph",
        eframe::NativeOptions::default(),
        Box::new(move |_| Ok(Box::new(app))),
    )?;
    Ok(complete)
}
