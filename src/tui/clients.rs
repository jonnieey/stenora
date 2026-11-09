//! The `:clients` overlay: one surface for viewing and managing clients.
//!
//! Modeled on the stamps form: the client list plus an add/rename form
//! live in one window. No separate read-only view or `n new` step. `d`
//! deletes the selected client after an inline confirmation on the same
//! surface (ADR-0002 forbids modal dialogs); the footer becomes
//! `delete #<id> <name>? y/Enter confirm · Esc cancel` and the overlay
//! waits for that one keypress before acting. Clients are stamp-context
//! markers only.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::theme::{dim, fg, sel, FIELD_ACCENT};
use crate::style::ClientOption;

/// The `:clients` overlay marker. The form itself lives in [`ClientForm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClientsOverlay;

impl ClientsOverlay {
    pub fn new() -> Self {
        Self
    }
}

/// The list + add/rename form for one overlay session.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientForm {
    pub clients: Vec<ClientOption>,
    pub selected: usize,
    /// The Name field buffer (for adding, or for the in-progress rename).
    pub name: String,
    /// Whether the Name field is being text-edited.
    pub editing: bool,
    /// `Some(id)` while renaming that client, `None` while adding.
    pub rename_target: Option<i64>,
    /// `Some((id, name))` while waiting for delete confirmation.
    pub confirm_delete: Option<(i64, String)>,
    pub error: Option<String>,
}

impl ClientForm {
    pub fn new(clients: Vec<ClientOption>) -> Self {
        Self {
            clients,
            selected: 0,
            name: String::new(),
            editing: false,
            rename_target: None,
            confirm_delete: None,
            error: None,
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.clients.is_empty() {
            self.selected = 0;
            return;
        }
        let len = self.clients.len() as isize;
        self.selected = (self.selected as isize + delta).clamp(0, len - 1) as usize;
        self.error = None;
    }

    pub fn selected_client(&self) -> Option<&ClientOption> {
        self.clients.get(self.selected)
    }

    /// Begin editing the Name field for adding a new client.
    pub fn begin_add(&mut self) {
        self.editing = true;
        self.rename_target = None;
        self.confirm_delete = None;
        self.error = None;
    }

    /// Begin renaming the selected client: the Name field is prefilled with
    /// its current name.
    pub fn begin_rename(&mut self) {
        if let Some(client) = self.selected_client().cloned() {
            self.name = client.name;
            self.editing = true;
            self.rename_target = Some(client.client_id);
            self.confirm_delete = None;
            self.error = None;
        }
    }

    /// Commit the edit buffer (the caller sends the add/rename command).
    pub fn commit_edit(&mut self) {
        self.editing = false;
        self.error = None;
    }

    /// Abandon the in-progress edit, restoring the buffer.
    pub fn cancel_edit(&mut self) {
        if let Some(id) = self.rename_target {
            self.name = self
                .clients
                .iter()
                .find(|client| client.client_id == id)
                .map(|client| client.name.clone())
                .unwrap_or_default();
        } else {
            self.name.clear();
        }
        self.editing = false;
        self.rename_target = None;
        self.error = None;
    }

    /// Request deletion of the selected client. The actual delete only
    /// happens after the inline confirmation keypress.
    pub fn request_delete(&mut self) {
        if let Some(client) = self.selected_client().cloned() {
            self.confirm_delete = Some((client.client_id, client.name));
            self.error = None;
        }
    }

    pub fn cancel_delete(&mut self) {
        self.confirm_delete = None;
    }

    /// Refresh the list after an engine change, keeping the selection on
    /// the same client when possible (or clamping onto the list).
    pub fn set_clients(&mut self, clients: Vec<ClientOption>, select_id: Option<i64>) {
        if let Some(id) = select_id {
            if let Some(index) = clients.iter().position(|client| client.client_id == id) {
                self.selected = index;
            } else {
                self.selected = 0;
            }
        } else if !clients.is_empty() {
            self.selected = self.selected.min(clients.len() - 1);
        } else {
            self.selected = 0;
        }
        self.clients = clients;
    }
}

/// Lines for the unified surface: header, list, NAME form, footer, error
/// and the inline delete confirmation.
pub fn form_lines(form: &ClientForm) -> Vec<Line<'static>> {
    let mut out = vec![
        Line::from(Span::styled(
            "j/k move · i edit · Enter save · Esc close".to_string(),
            dim(),
        )),
        Line::from(""),
    ];
    if form.clients.is_empty() {
        out.push(Line::from(Span::styled(
            "No clients yet.".to_string(),
            dim(),
        )));
    } else {
        for (index, client) in form.clients.iter().enumerate() {
            let marker = if index == form.selected {
                Span::styled(">", fg(ratatui::style::Color::Yellow))
            } else {
                Span::styled(" ", Style::new())
            };
            out.push(Line::from(vec![
                marker,
                Span::styled(" ".to_string(), Style::new()),
                Span::styled(
                    format!("  #{}  {}", client.client_id, client.name),
                    if index == form.selected {
                        sel()
                    } else {
                        Style::new()
                    },
                ),
            ]));
        }
    }
    out.push(Line::from(""));
    out.push(Line::from(Span::styled(
        "NAME".to_string(),
        ratatui::style::Style::new()
            .fg(FIELD_ACCENT)
            .add_modifier(ratatui::style::Modifier::BOLD),
    )));
    // Name field with a placeholder when empty.
    let field_style = if form.editing { sel() } else { Style::new() };
    let name_line = if form.name.is_empty() && !form.editing {
        Line::from(vec![
            Span::styled(">", fg(ratatui::style::Color::Yellow)),
            Span::styled(" ".to_string(), Style::new()),
            Span::styled("[ ".to_string(), dim()),
            Span::styled("e.g. Example Client Ltd".to_string(), dim()),
            Span::styled(" ]".to_string(), dim()),
        ])
    } else if form.editing {
        Line::from(vec![
            Span::styled(">", fg(ratatui::style::Color::Yellow)),
            Span::styled(" ".to_string(), Style::new()),
            Span::styled("[ ".to_string(), field_style),
            Span::styled(format!("{}|", form.name), field_style),
            Span::styled(" ]".to_string(), field_style),
        ])
    } else {
        Line::from(vec![
            Span::styled(">", fg(ratatui::style::Color::Yellow)),
            Span::styled(" ".to_string(), Style::new()),
            Span::styled("[ ".to_string(), Style::new()),
            Span::styled(form.name.clone(), field_style),
            Span::styled(" ]".to_string(), Style::new()),
        ])
    };
    out.push(name_line);
    out.push(Line::from(""));
    if let Some((id, name)) = &form.confirm_delete {
        out.push(Line::from(Span::styled(
            format!("delete #{id} {name}? y/Enter confirm · Esc cancel"),
            fg(FIELD_ACCENT),
        )));
    } else {
        out.push(Line::from(Span::styled(
            "d delete selected · r rename · Enter add".to_string(),
            dim(),
        )));
    }
    if let Some(error) = &form.error {
        out.push(Line::from(Span::styled(
            format!("error: {error}"),
            fg(FIELD_ACCENT),
        )));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Vec<ClientOption> {
        vec![
            ClientOption {
                client_id: 1,
                name: "Example Client Ltd".to_string(),
            },
            ClientOption {
                client_id: 2,
                name: "Acme Audio".to_string(),
            },
        ]
    }

    #[test]
    fn the_list_and_name_form_share_one_surface() {
        let form = ClientForm::new(options());
        let text = form_lines(&form)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("j/k move"), "{text}");
        assert!(text.contains("#1  Example Client Ltd"), "{text}");
        assert!(text.contains("#2  Acme Audio"), "{text}");
        assert!(text.contains("NAME"), "{text}");
        assert!(text.contains("[ e.g. Example Client Ltd ]"), "{text}");
        assert!(
            text.contains("d delete selected · r rename · Enter add"),
            "{text}"
        );
    }

    #[test]
    fn empty_state_shows_no_clients_and_the_placeholder() {
        let form = ClientForm::new(Vec::new());
        let text = form_lines(&form)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("No clients yet"), "{text}");
        assert!(text.contains("[ e.g. Example Client Ltd ]"), "{text}");
    }

    #[test]
    fn the_delete_confirmation_replaces_the_footer_inline() {
        let mut form = ClientForm::new(options());
        // Requesting delete must not delete: it only arms the confirmation.
        form.request_delete();
        assert_eq!(
            form.confirm_delete,
            Some((1, "Example Client Ltd".to_string()))
        );
        assert_eq!(form.clients.len(), 2, "nothing deleted yet");
        let text = form_lines(&form)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("delete #1 Example Client Ltd? y/Enter confirm · Esc cancel"),
            "{text}"
        );
        form.cancel_delete();
        assert_eq!(form.confirm_delete, None);
    }

    #[test]
    fn errors_name_the_field() {
        let mut form = ClientForm::new(options());
        form.error = Some("client name must not be empty".to_string());
        let text = form_lines(&form)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("error: client name must not be empty"),
            "{text}"
        );
    }

    #[test]
    fn rename_prefills_the_name_field_and_selection_moves() {
        let mut form = ClientForm::new(options());
        form.move_selection(1);
        assert_eq!(form.selected, 1);
        form.begin_rename();
        assert_eq!(form.name, "Acme Audio");
        assert_eq!(form.rename_target, Some(2));
        assert!(form.editing);
        form.cancel_edit();
        assert!(!form.editing);
        assert_eq!(form.name, "Acme Audio");
    }
}
