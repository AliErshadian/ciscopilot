use std::collections::HashMap;

use eframe::egui::{self, Color32, FontId, Stroke};

use crate::gui::theme;
use crate::topology::models::NetworkTopology;

pub struct TopologyView {
    zoom: f32,
    pan: egui::Vec2,
    offsets: HashMap<String, egui::Vec2>,
    show_dhcp: bool,
    show_labels: bool,
    search: String,
}

impl Default for TopologyView {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            offsets: HashMap::new(),
            show_dhcp: false,
            show_labels: true,
            search: String::new(),
        }
    }
}

pub fn draw_topology(
    ui: &mut egui::Ui,
    topology: &NetworkTopology,
    selected: &mut Option<String>,
    view: &mut TopologyView,
) {
    let p = theme::colors(ui);
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut view.search)
                .hint_text("Find a device on the map")
                .desired_width(190.0),
        );
        if ui.button("−").on_hover_text("Zoom out").clicked() {
            view.zoom = (view.zoom / 1.2).max(0.35);
        }
        ui.label(format!("{:.0}%", view.zoom * 100.0));
        if ui.button("+").on_hover_text("Zoom in").clicked() {
            view.zoom = (view.zoom * 1.2).min(2.5);
        }
        if ui.button("Reset view").clicked() {
            view.zoom = 1.0;
            view.pan = egui::Vec2::ZERO;
            view.offsets.clear();
        }
        ui.checkbox(&mut view.show_labels, "Link labels");
        ui.checkbox(
            &mut view.show_dhcp,
            format!("DHCP clients ({})", topology.dhcp_clients.len()),
        );
    });

    let available = ui.available_size().max(egui::vec2(200.0, 200.0));
    let (response, painter) = ui.allocate_painter(available, egui::Sense::click_and_drag());
    let rect = response.rect;
    let painter = painter.with_clip_rect(rect);

    painter.rect_filled(rect, 10.0, p.surface);

    let grid = 28.0;
    let mut x = rect.left() + view.pan.x.rem_euclid(grid);
    while x < rect.right() {
        let mut y = rect.top() + view.pan.y.rem_euclid(grid);
        while y < rect.bottom() {
            painter.circle_filled(egui::pos2(x, y), 1.0, p.border);
            y += grid;
        }
        x += grid;
    }

    if response.dragged() {
        view.pan += response.drag_delta();
    }
    if response.clicked() {
        *selected = None;
    }
    if response.hovered() {
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if scroll.abs() > 0.0 {
            let old = view.zoom;
            view.zoom = (view.zoom * (scroll * 0.002).exp()).clamp(0.35, 2.5);
            if let Some(pointer) = ui.input(|input| input.pointer.hover_pos()) {
                let anchor = pointer - rect.center() - view.pan;
                view.pan -= anchor * (view.zoom / old - 1.0);
            }
        }
    }

    let mut depths: Vec<usize> = topology.nodes.iter().map(|node| node.depth).collect();
    depths.sort_unstable();
    depths.dedup();

    let mut base: HashMap<String, egui::Vec2> = HashMap::new();
    let levels = depths.len().max(1);
    let usable_height = (rect.height() - if view.show_dhcp { 190.0 } else { 130.0 }).max(80.0);

    for (level, depth) in depths.iter().enumerate() {
        let nodes: Vec<_> = topology
            .nodes
            .iter()
            .filter(|node| node.depth == *depth)
            .collect();
        let count = nodes.len();
        let y = if levels == 1 {
            0.0
        } else {
            -usable_height / 2.0 + usable_height * level as f32 / (levels - 1) as f32
                - if view.show_dhcp { 30.0 } else { 0.0 }
        };
        for (index, node) in nodes.iter().enumerate() {
            let x = if count == 1 {
                0.0
            } else {
                let width = (rect.width() - 210.0).max(100.0);
                -width / 2.0 + width * index as f32 / (count - 1) as f32
            };
            base.insert(node.name.clone(), egui::vec2(x, y));
        }
    }

    let zoom = view.zoom;
    let transform = |position: egui::Vec2| rect.center() + view.pan + position * zoom;
    let mut positions: HashMap<String, egui::Pos2> = base
        .iter()
        .map(|(name, position)| {
            let offset = view.offsets.get(name).copied().unwrap_or(egui::Vec2::ZERO);
            (name.clone(), transform(*position + offset))
        })
        .collect();

    let node_size = egui::vec2(166.0, 76.0) * zoom;

    // Handle node dragging before drawing so links follow the node.
    let mut interactions = Vec::new();
    for node in &topology.nodes {
        let Some(position) = positions.get_mut(&node.name) else {
            continue;
        };
        let node_rect = egui::Rect::from_center_size(*position, node_size);
        let interaction = ui.interact(
            node_rect.intersect(rect),
            ui.id().with(("topology_node", &node.name)),
            egui::Sense::click_and_drag(),
        );
        if interaction.dragged() {
            let delta = interaction.drag_delta();
            *view.offsets.entry(node.name.clone()).or_default() += delta / zoom;
            *position += delta;
        }
        if interaction.clicked() {
            *selected = Some(node.name.clone());
        }
        interactions.push(interaction);
    }

    for link in &topology.links {
        let (Some(start), Some(end)) = (
            positions.get(&link.local_device),
            positions.get(&link.remote_device),
        ) else {
            continue;
        };
        let highlighted = selected
            .as_ref()
            .is_some_and(|name| name == &link.local_device || name == &link.remote_device);
        let color = if highlighted {
            p.accent
        } else if selected.is_some() {
            p.border
        } else {
            p.accent.gamma_multiply(0.65)
        };
        painter.line_segment(
            [*start, *end],
            Stroke::new(if highlighted { 2.8_f32 } else { 1.8_f32 }, color),
        );

        if view.show_labels && zoom >= 0.55 {
            let midpoint = egui::pos2((start.x + end.x) / 2.0, (start.y + end.y) / 2.0);
            let label = format!(
                "{} ↔ {}",
                short_interface(&link.local_interface),
                short_interface(&link.remote_interface)
            );
            let galley = painter.layout_no_wrap(
                label,
                FontId::proportional((11.0 * zoom).max(8.0)),
                p.muted,
            );
            let label_rect =
                egui::Rect::from_center_size(midpoint, galley.size() + egui::vec2(12.0, 6.0));
            painter.rect(
                label_rect,
                5.0,
                p.surface,
                Stroke::new(1.0_f32, p.border),
                egui::StrokeKind::Inside,
            );
            painter.galley(midpoint - galley.size() / 2.0, galley, p.muted);
        }
    }

    if view.show_dhcp {
        let mut clients: HashMap<&str, Vec<_>> = HashMap::new();
        for client in &topology.dhcp_clients {
            clients
                .entry(client.dhcp_server.as_str())
                .or_default()
                .push(client);
        }
        for (server, clients) in clients {
            let Some(router) = positions.get(server) else {
                continue;
            };
            for (index, client) in clients.iter().enumerate() {
                let row = index / 3;
                let column = index % 3;
                let row_count = (clients.len() - row * 3).min(3);
                let x = (column as f32 - (row_count as f32 - 1.0) / 2.0) * 132.0;
                let position = *router + egui::vec2(x, 100.0 + row as f32 * 65.0) * zoom;
                painter.line_segment(
                    [*router + egui::vec2(0.0, node_size.y / 2.0), position],
                    Stroke::new(1.0_f32, p.muted),
                );
                let client_rect =
                    egui::Rect::from_center_size(position, egui::vec2(122.0, 48.0) * zoom);
                painter.rect(
                    client_rect,
                    7.0,
                    p.raised,
                    Stroke::new(1.0_f32, p.border),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    position - egui::vec2(0.0, 8.0) * zoom,
                    egui::Align2::CENTER_CENTER,
                    &client.ip_address,
                    FontId::proportional((11.0 * zoom).max(7.0)),
                    p.text,
                );
                painter.text(
                    position + egui::vec2(0.0, 9.0) * zoom,
                    egui::Align2::CENTER_CENTER,
                    "DHCP client",
                    FontId::proportional((10.0 * zoom).max(7.0)),
                    p.muted,
                );
            }
        }
    }

    let search = view.search.trim().to_lowercase();
    let mut interaction_index = 0;
    for node in &topology.nodes {
        let Some(position) = positions.get(&node.name) else {
            continue;
        };
        let interaction = &interactions[interaction_index];
        interaction_index += 1;

        let node_rect = egui::Rect::from_center_size(*position, node_size);
        let is_selected = selected.as_deref() == Some(node.name.as_str());
        let matching = search.is_empty()
            || node.name.to_lowercase().contains(&search)
            || node.ip_address.to_lowercase().contains(&search);
        let status = if node.reachable { p.green } else { p.red };
        let border = if is_selected || (!search.is_empty() && matching) {
            p.accent
        } else {
            p.border
        };

        painter.rect_filled(
            node_rect.translate(egui::vec2(0.0, 4.0) * zoom),
            10.0 * zoom,
            Color32::from_black_alpha(35),
        );
        painter.rect(
            node_rect,
            10.0 * zoom,
            if matching { p.raised } else { p.surface },
            Stroke::new(if is_selected { 2.5_f32 } else { 1.2_f32 }, border),
            egui::StrokeKind::Inside,
        );

        let text_color = if matching { p.text } else { p.muted };
        painter.text(
            *position - egui::vec2(0.0, 19.0) * zoom,
            egui::Align2::CENTER_CENTER,
            &node.name,
            FontId::proportional((15.0 * zoom).max(8.0)),
            text_color,
        );
        painter.text(
            *position + egui::vec2(0.0, 2.0) * zoom,
            egui::Align2::CENTER_CENTER,
            &node.ip_address,
            FontId::monospace((11.0 * zoom).max(7.0)),
            p.muted,
        );
        painter.circle_filled(
            *position + egui::vec2(-29.0, 23.0) * zoom,
            3.5 * zoom,
            status,
        );
        painter.text(
            *position + egui::vec2(3.0, 23.0) * zoom,
            egui::Align2::CENTER_CENTER,
            if node.reachable { "ONLINE" } else { "OFFLINE" },
            FontId::proportional((10.0 * zoom).max(7.0)),
            status,
        );

        if interaction.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        interaction.clone().on_hover_text(format!(
            "{}\n{}\nDepth {}\nDrag to move this device",
            node.name, node.ip_address, node.depth
        ));
    }

    painter.text(
        rect.left_bottom() + egui::vec2(14.0, -14.0),
        egui::Align2::LEFT_BOTTOM,
        "Scroll to zoom  •  Drag background to pan  •  Drag devices to rearrange",
        FontId::proportional(11.0),
        p.muted,
    );

    if topology.nodes.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No devices in the inventory",
            FontId::proportional(16.0),
            p.muted,
        );
    }
}

fn short_interface(interface: &str) -> String {
    interface
        .replace("GigabitEthernet", "Gi")
        .replace("FastEthernet", "Fa")
        .replace("Ethernet", "Eth")
}
