mod canvas;

use canvas::{Edge, GraphCanvas, Node, Tone};
use dflow_core::analysis::SymbolChangeKind;
use dflow_core::comparison::Comparison;
use dflow_core::graph::EdgeChangeKind;
use dflow_core::layout::{self, Layout};
use dflow_core::report::AnalysisSession;
use eframe::egui::{self, Key};
use std::io::{self, Write};

struct Projection {
    layout: Layout,
    canvas: GraphCanvas,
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

    Projection { layout, canvas }
}

struct App {
    session: AnalysisSession,
    depth: usize,
    projection: Projection,
}

impl App {
    fn new(session: AnalysisSession, depth: usize) -> Self {
        Self {
            projection: project(&session, depth),
            session,
            depth,
        }
    }

    fn change_depth(&mut self, depth: usize) {
        if depth == self.depth {
            return;
        }

        self.depth = depth;
        self.projection = project(&self.session, depth);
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

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                if self.projection.layout.components.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label("No changed symbols or edges at this depth.");
                    });
                    return;
                }

                self.projection.canvas.show(ui);
            });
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
