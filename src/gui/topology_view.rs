
use eframe::egui;
use std::collections::HashMap;

use crate::topology::models::NetworkTopology;

pub fn draw_topology(
    ui: &mut egui::Ui,
    topology: &NetworkTopology,
    selected: &mut Option<String>,
) {
    let available = ui.available_size();

    let (response, painter) =
        ui.allocate_painter(available, egui::Sense::hover());

    let rect = response.rect;
    let center = rect.center();

    let mut positions: HashMap<String, egui::Pos2> = HashMap::new();

    let max_depth = topology
        .nodes
        .iter()
        .map(|node| node.depth)
        .max()
        .unwrap_or(0);

    // -------------------------------------------------
    // ROUTER POSITIONS
    // -------------------------------------------------

    for depth in 0..=max_depth {
        let nodes: Vec<_> = topology
            .nodes
            .iter()
            .filter(|node| node.depth == depth)
            .collect();

        let count = nodes.len();

        for (index, node) in nodes.iter().enumerate() {
            let x = if count == 1 {
                center.x
            } else {
                rect.left()
                    + 120.0
                    + (rect.width() - 240.0)
                        * index as f32
                        / (count - 1) as f32
            };

            let y = rect.top() + 100.0 + depth as f32 * 170.0;

            positions.insert(
                node.name.clone(),
                egui::pos2(x, y),
            );
        }
    }

    // -------------------------------------------------
    // CDP CONNECTIONS
    // -------------------------------------------------

    for link in &topology.links {
        let (Some(start), Some(end)) = (
            positions.get(&link.local_device),
            positions.get(&link.remote_device),
        ) else {
            continue;
        };

        painter.line_segment(
            [*start, *end],
            egui::Stroke::new(
                2.5,
                egui::Color32::from_rgb(70, 160, 220),
            ),
        );

        let midpoint = egui::pos2(
            (start.x + end.x) / 2.0,
            (start.y + end.y) / 2.0,
        );

        painter.text(
            midpoint + egui::vec2(0.0, -18.0),
            egui::Align2::CENTER_CENTER,
            format!(
                "{} ↔ {}",
                short_interface(&link.local_interface),
                short_interface(&link.remote_interface),
            ),
            egui::FontId::proportional(11.0),
            egui::Color32::LIGHT_GRAY,
        );
    }

    // -------------------------------------------------
    // ROUTER NODES
    // -------------------------------------------------

    for node in &topology.nodes {
        let Some(position) = positions.get(&node.name) else {
            continue;
        };

        let node_rect = egui::Rect::from_center_size(
            *position,
            egui::vec2(145.0, 75.0),
        );

        let is_selected =
            selected.as_deref() == Some(&node.name);

        let fill = if node.reachable {
            egui::Color32::from_rgb(25, 75, 65)
        } else {
            egui::Color32::from_rgb(85, 35, 35)
        };

        let stroke_color = if is_selected {
            egui::Color32::YELLOW
        } else {
            egui::Color32::from_rgb(80, 150, 170)
        };

        painter.rect(
            node_rect,
            10.0,
            fill,
            egui::Stroke::new(2.0, stroke_color),
            egui::StrokeKind::Outside,
        );

        painter.text(
            node_rect.center() - egui::vec2(0.0, 12.0),
            egui::Align2::CENTER_CENTER,
            format!("ROUTER: {}", node.name),
            egui::FontId::proportional(14.0),
            egui::Color32::WHITE,
        );

        painter.text(
            node_rect.center() + egui::vec2(0.0, 10.0),
            egui::Align2::CENTER_CENTER,
            &node.ip_address,
            egui::FontId::proportional(11.0),
            egui::Color32::LIGHT_GRAY,
        );

        painter.text(
            node_rect.center() + egui::vec2(0.0, 26.0),
            egui::Align2::CENTER_CENTER,
            if node.reachable { "ONLINE" } else { "OFFLINE" },
            egui::FontId::proportional(10.0),
            if node.reachable {
                egui::Color32::GREEN
            } else {
                egui::Color32::RED
            },
        );

        let interaction = ui.interact(
            node_rect,
            ui.id().with(&node.name),
            egui::Sense::click(),
        );

        if interaction.clicked() {
            *selected = Some(node.name.clone());
        }

        if interaction.hovered() {
            ui.ctx().set_cursor_icon(
                egui::CursorIcon::PointingHand,
            );
        }
    }

    // -------------------------------------------------
    // DHCP CLIENT NODES
    // -------------------------------------------------

    let mut clients_by_server: HashMap<
        String,
        Vec<&crate::topology::models::DhcpClientNode>,
    > = HashMap::new();

    for client in &topology.dhcp_clients {
        clients_by_server
            .entry(client.dhcp_server.clone())
            .or_default()
            .push(client);
    }

    for (server_name, clients) in clients_by_server {
        let Some(router_position) = positions.get(&server_name) else {
            continue;
        };

        let client_width = 130.0;
        let client_height = 55.0;
        let horizontal_gap = 18.0;
        let clients_per_row = 3usize;

        for (index, client) in clients.iter().enumerate() {
            let row = index / clients_per_row;
            let column = index % clients_per_row;

            let row_count = clients
                .len()
                .saturating_sub(row * clients_per_row)
                .min(clients_per_row);

            let total_width =
                row_count as f32 * client_width
                    + (row_count.saturating_sub(1) as f32)
                        * horizontal_gap;

            let start_x = router_position.x - total_width / 2.0;

            let x = start_x
                + column as f32
                    * (client_width + horizontal_gap)
                + client_width / 2.0;

            let y = router_position.y
                + 115.0
                + row as f32 * 85.0;

            let client_position = egui::pos2(x, y);

            // Connection to the DHCP-serving router.
            painter.line_segment(
                [
                    *router_position + egui::vec2(0.0, 38.0),
                    client_position - egui::vec2(0.0, 28.0),
                ],
                egui::Stroke::new(
                    1.8,
                    egui::Color32::from_rgb(70, 180, 220),
                ),
            );

            let client_rect = egui::Rect::from_center_size(
                client_position,
                egui::vec2(client_width, client_height),
            );

            painter.rect(
                client_rect,
                8.0,
                egui::Color32::from_rgb(30, 55, 95),
                egui::Stroke::new(
                    1.5,
                    egui::Color32::from_rgb(75, 160, 220),
                ),
                egui::StrokeKind::Outside,
            );

            painter.text(
                client_position - egui::vec2(0.0, 12.0),
                egui::Align2::CENTER_CENTER,
                format!("DHCP: {}", client.ip_address),
                egui::FontId::proportional(11.0),
                egui::Color32::WHITE,
            );

            painter.text(
                client_position + egui::vec2(0.0, 8.0),
                egui::Align2::CENTER_CENTER,
                &client.mac_address,
                egui::FontId::proportional(9.0),
                egui::Color32::LIGHT_GRAY,
            );

            painter.text(
                client_position + egui::vec2(0.0, 21.0),
                egui::Align2::CENTER_CENTER,
                &client.client_type,
                egui::FontId::proportional(9.0),
                egui::Color32::LIGHT_BLUE,
            );
        }
    }
}

fn short_interface(interface: &str) -> String {
    interface
        .replace("GigabitEthernet", "Gi")
        .replace("FastEthernet", "Fa")
        .replace("Ethernet", "Eth")
}
