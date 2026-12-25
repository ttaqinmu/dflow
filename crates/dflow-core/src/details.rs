//! Plain-text node details shared by the terminal and native graph views.

use crate::analysis::SymbolChangeKind;
use crate::git::SnapshotRole;
use crate::graph::EdgeChangeKind;
use crate::layout::Component;
use crate::report::{AnalysisSession, EdgeContributor, FocusedNode};
use std::collections::BTreeMap;

pub fn change_name(kind: SymbolChangeKind) -> &'static str {
    match kind {
        SymbolChangeKind::Added => "added",
        SymbolChangeKind::Modified => "modified",
        SymbolChangeKind::Deleted => "deleted",
    }
}

pub fn role_name(role: SnapshotRole) -> &'static str {
    match role {
        SnapshotRole::Base => "base",
        SnapshotRole::Target => "target",
    }
}

fn path(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Detail lines for focused node `id` inside `component`: change kinds, changed edges with
/// their call sites, each snapshot's symbol with a captured source excerpt and call evidence,
/// then cycle membership. Text is unsanitized.
pub fn node(
    session: &AnalysisSession,
    nodes: &BTreeMap<String, FocusedNode>,
    edges: &BTreeMap<(String, String), Vec<EdgeContributor>>,
    id: &str,
    component: &Component,
) -> Vec<String> {
    let label = |id: &str| {
        session
            .file_label(&nodes[id])
            .unwrap_or_else(|| id.to_owned())
    };
    let graph = |role| match role {
        SnapshotRole::Base => &session.base_graph,
        SnapshotRole::Target => &session.target_graph,
    };

    let provenance = &nodes[id];
    let mut lines = Vec::new();

    for change in &provenance.changes {
        lines.push(format!("Change: {}", change_name(*change)));
    }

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

        let where_at = graph(role)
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
            "Edge {} [{}]: {} -> {}{}",
            if change.kind == EdgeChangeKind::Added {
                "added"
            } else {
                "deleted"
            },
            role_name(role),
            label(&change.caller_view),
            label(&change.callee_view),
            where_at
        ));
    }

    for (role, native) in [
        (SnapshotRole::Base, &provenance.base),
        (SnapshotRole::Target, &provenance.target),
    ] {
        let Some(native) = native else { continue };
        let graph = graph(role);
        let node = &graph.graph[graph.ids[native]];

        lines.push(format!("Snapshot: {}", role_name(role)));

        if let Some(symbol) = &node.symbol {
            let range = symbol.source.range;

            lines.push(format!("Kind: {:?}", symbol.kind));
            lines.push(format!("Path: {}", path(&symbol.source.path)));
            lines.push(format!(
                "Range: {}:{}-{}:{}",
                range.start.line, range.start.byte_column, range.end.line, range.end.byte_column
            ));

            let captured = match role {
                SnapshotRole::Base => &session.capture.pair.base,
                SnapshotRole::Target => &session.capture.pair.target,
            };

            if let Some(file) = captured.files.get(&symbol.source.path) {
                lines.push(format!("Source [{}]:", role_name(role)));
                for (line_no, content) in String::from_utf8_lossy(&file.bytes)
                    .lines()
                    .enumerate()
                    .skip(range.start.line.saturating_sub(2))
                    .take(5)
                {
                    lines.push(format!("{:>4} {content}", line_no + 1));
                }
            }
        } else {
            lines.push(format!(
                "Module: {}",
                path(node.module_path.as_deref().unwrap_or_default())
            ));
        }

        let mut related = 0;
        for call in &graph.calls {
            if call.caller != *native && call.target.as_deref() != Some(native) {
                continue;
            }

            if related == 0 {
                lines.push(format!("Call evidence [{}]:", role_name(role)));
            }

            let direction = if call.caller == *native {
                "calls"
            } else {
                "called by"
            };

            let outcome = call
                .target
                .as_ref()
                .map(|target| {
                    let target = &graph.graph[graph.ids[target]];
                    target.symbol.as_ref().map_or_else(
                        || path(target.module_path.as_deref().unwrap_or_default()),
                        |symbol| symbol.name.clone(),
                    )
                })
                .unwrap_or_else(|| format!("unresolved ({:?})", call.reason));

            lines.push(format!(
                "{direction} {} -> {outcome} @ {}:{}",
                call.expression,
                path(&call.source.path),
                call.source.range.start.line
            ));
            related += 1;
        }

        if related == 0 {
            lines.push(format!("No call-site evidence [{}]", role_name(role)));
        }
    }

    if component.cycle {
        lines.push("Cycle members (combined view):".to_owned());

        for member in &component.members {
            lines.push(format!("- {}", label(member)));
        }

        for ((caller, callee), contributors) in edges {
            if component.members.contains(caller) && component.members.contains(callee) {
                for (role, _, _) in contributors {
                    lines.push(format!(
                        "Edge [{}]: {} -> {}",
                        role_name(*role),
                        label(caller),
                        label(callee)
                    ));
                }
            }
        }
    }

    lines
}

/// Capture, extraction and matching diagnostics under a `Diagnostics:` heading; empty when
/// there are none. Text is unsanitized.
pub fn diagnostics(session: &AnalysisSession) -> Vec<String> {
    let capture = &session.capture.diagnostics;
    let extracted = session
        .base
        .diagnostics
        .iter()
        .chain(&session.target.diagnostics)
        .chain(&session.changes.diagnostics);

    let mut lines: Vec<String> = capture
        .iter()
        .map(|item| format!("Git {}: {}", path(&item.path), item.message))
        .chain(extracted.map(|item| {
            format!(
                "{:?} [{}] {}: {}",
                item.kind,
                role_name(item.snapshot),
                path(&item.path),
                item.message
            )
        }))
        .collect();

    if !lines.is_empty() {
        lines.insert(0, "Diagnostics:".to_owned());
    }

    lines
}
