//! Style selection and resolution.
//!
//! The reference resolves a style at timestamp-insertion time:
//!
//! 1. an explicit override id, when active;
//! 2. the selected client's column for the requested type;
//! 3. style id 0;
//! 4. a generated default, with a notification.
//!
//! Two quirks are preserved deliberately, because issue 03 asks for the
//! reference fallback order rather than a tidier one:
//!
//! * `Unclearends` reads the client's **`Unclear_style`** column (unclears and
//!   unclear-ends share one client setting), while the row itself is looked up
//!   as type `Unclearends`.
//! * when a client row exists but the style row its column points at is
//!   missing, the reference goes straight to the generated default — it does
//!   not retry style 0. Style 0 is only reached when the client row itself is
//!   absent.
//!
//! Every fallback is recorded in [`StyleResolution::fallbacks`] so the CLI can
//! report it, including the override-missing path that the reference falls
//! back through silently.

use std::fmt;

use clap::ValueEnum;

use crate::timestamp::StampStyle;

/// The `TimeStampStyles.Style_type` values the reference understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StyleType {
    Timestamp,
    Unclear,
    Unclearends,
    User1,
    User2,
    User3,
}

impl StyleType {
    /// The literal `Style_type` stored in the database (case-sensitive).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timestamp => "Timestamp",
            Self::Unclear => "Unclear",
            Self::Unclearends => "Unclearends",
            Self::User1 => "User1",
            Self::User2 => "User2",
            Self::User3 => "User3",
        }
    }

    /// The `Clients` column used to choose this type's style id.
    ///
    /// `Unclearends` intentionally reads `Unclear_style`.
    pub fn client_column(self) -> &'static str {
        match self {
            Self::Timestamp => "Timestamp_style",
            Self::Unclear | Self::Unclearends => "Unclear_style",
            Self::User1 => "User1_style",
            Self::User2 => "User2_style",
            Self::User3 => "User3_style",
        }
    }
}

impl fmt::Display for StyleType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The kind of timestamp a caller asks for.
///
/// This is wider than [`StyleType`] because the reference has several requests
/// that all resolve through the `Timestamp` style: bookmarks, comments, table
/// timestamps and the OSD timecode request. Only `OnScreenDisplay` applies the
/// per-file timecode offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
pub enum StampKind {
    /// Plain `get_time` timestamp (`Timestamp` style).
    #[value(alias = "timestamp", alias = "s")]
    Standard,
    /// `get_unclear` timestamp (`Unclear` style).
    #[value(alias = "u")]
    Unclear,
    /// `get_unclearends` timestamp (`Unclearends` style, `Unclear` client column).
    #[value(alias = "unclear-end", alias = "ue")]
    Unclearends,
    /// `get_user1` timestamp (`User1` style).
    #[value(alias = "user-1", alias = "usr1")]
    User1,
    /// `get_user2` timestamp (`User2` style).
    #[value(alias = "user-2", alias = "usr2")]
    User2,
    /// `get_user3` timestamp (`User3` style).
    #[value(alias = "user-3", alias = "usr3")]
    User3,
    /// `get_timeB` bookmark timestamp (shared `Timestamp` style).
    #[value(alias = "b")]
    Bookmark,
    /// Comment/annotation timestamp (shared `Timestamp` style).
    #[value(alias = "annotation", alias = "a")]
    Comment,
    /// Table timestamp (shared `Timestamp` style).
    #[value(alias = "t")]
    Table,
    /// `get_timecode` timestamp (shared `Timestamp` style + timecode offset).
    #[value(name = "on-screen-display", alias = "osd", alias = "timecode")]
    OnScreenDisplay,
}

impl StampKind {
    pub fn style_type(self) -> StyleType {
        match self {
            Self::Standard
            | Self::Bookmark
            | Self::Comment
            | Self::Table
            | Self::OnScreenDisplay => StyleType::Timestamp,
            Self::Unclear => StyleType::Unclear,
            Self::Unclearends => StyleType::Unclearends,
            Self::User1 => StyleType::User1,
            Self::User2 => StyleType::User2,
            Self::User3 => StyleType::User3,
        }
    }

    /// Only the on-screen-display request adds the file's timecode offset.
    pub fn applies_timecode_offset(self) -> bool {
        matches!(self, Self::OnScreenDisplay)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Unclear => "unclear",
            Self::Unclearends => "unclearends",
            Self::User1 => "user1",
            Self::User2 => "user2",
            Self::User3 => "user3",
            Self::Bookmark => "bookmark",
            Self::Comment => "comment",
            Self::Table => "table",
            Self::OnScreenDisplay => "on-screen-display",
        }
    }
}

impl fmt::Display for StampKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where the resolved style came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedFrom {
    Override,
    Client,
    StyleZero,
    GeneratedDefault,
}

impl ResolvedFrom {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Client => "client",
            Self::StyleZero => "style-zero",
            Self::GeneratedDefault => "generated-default",
        }
    }
}

/// What a client row says about a style type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientStyle {
    /// No client row with that id.
    MissingClient,
    /// The client row exists but the column is NULL.
    Unset,
    /// The client's chosen style id.
    StyleId(i64),
}

/// A fallback taken during resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fallback {
    OverrideMissing {
        style_type: StyleType,
        style_id: i64,
    },
    ClientMissing {
        client_id: i64,
    },
    ClientStyleUnset {
        client_id: i64,
        style_type: StyleType,
    },
    ClientStyleMissing {
        style_type: StyleType,
        style_id: i64,
    },
    StyleZeroMissing {
        style_type: StyleType,
    },
}

impl Fallback {
    /// Human-readable report for the CLI's stderr.
    pub fn message(&self) -> String {
        match self {
            Self::OverrideMissing {
                style_type,
                style_id,
            } => format!(
                "style {style_type} #{style_id} not found; falling back to the client/style-0 resolution"
            ),
            Self::ClientMissing { client_id } => {
                format!("client #{client_id} not found; falling back to style 0")
            }
            Self::ClientStyleUnset {
                client_id,
                style_type,
            } => format!(
                "client #{client_id} has no {style_type} style; falling back to style 0"
            ),
            Self::ClientStyleMissing {
                style_type,
                style_id,
            } => format!(
                "style {style_type} #{style_id} not found; falling back to the generated default"
            ),
            Self::StyleZeroMissing { style_type } => format!(
                "style {style_type} #0 not found; falling back to the generated default"
            ),
        }
    }
}

/// A style plus provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleResolution {
    pub style: StampStyle,
    pub style_type: StyleType,
    /// The id of the row that produced the style, or `None` for the generated
    /// default.
    pub style_id: Option<i64>,
    pub resolved_from: ResolvedFrom,
    pub fallbacks: Vec<Fallback>,
}

/// A read-only source of style rows and client style ids.
pub trait StyleStore {
    fn style(&self, style_type: StyleType, style_id: i64)
        -> Result<Option<StampStyle>, StoreError>;

    /// What the client row says about `style_type`.
    fn client_style(
        &self,
        client_id: i64,
        style_type: StyleType,
    ) -> Result<ClientStyle, StoreError>;
}

/// An error from a style store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError {
    message: String,
}

impl StoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StoreError {}

/// A store with no rows; used when no database exists yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmptyStyleStore;

impl StyleStore for EmptyStyleStore {
    fn style(
        &self,
        _style_type: StyleType,
        _style_id: i64,
    ) -> Result<Option<StampStyle>, StoreError> {
        Ok(None)
    }

    fn client_style(
        &self,
        _client_id: i64,
        _style_type: StyleType,
    ) -> Result<ClientStyle, StoreError> {
        Ok(ClientStyle::MissingClient)
    }
}

/// Resolve the style the reference would use for this request.
///
/// `override_id` is the reference's `style_id_override`: `0` means "no
/// override". `client_id` is the selected client; `None` (and client id `0`,
/// the reference's spin-control sentinel) models "no client selected", which
/// goes to style 0.
pub fn resolve_style(
    store: &dyn StyleStore,
    style_type: StyleType,
    override_id: i64,
    client_id: Option<i64>,
) -> Result<StyleResolution, StoreError> {
    let mut fallbacks = Vec::new();
    let client_id = client_id.filter(|id| *id != 0);

    if override_id != 0 {
        if let Some(style) = store.style(style_type, override_id)? {
            return Ok(StyleResolution {
                style,
                style_type,
                style_id: Some(override_id),
                resolved_from: ResolvedFrom::Override,
                fallbacks,
            });
        }
        fallbacks.push(Fallback::OverrideMissing {
            style_type,
            style_id: override_id,
        });
    }

    if let Some(client_id) = client_id {
        match store.client_style(client_id, style_type)? {
            ClientStyle::StyleId(style_id) => {
                if let Some(style) = store.style(style_type, style_id)? {
                    return Ok(StyleResolution {
                        style,
                        style_type,
                        style_id: Some(style_id),
                        resolved_from: ResolvedFrom::Client,
                        fallbacks,
                    });
                }
                // Reference nuance: a missing row behind an existing client
                // goes straight to the generated default.
                fallbacks.push(Fallback::ClientStyleMissing {
                    style_type,
                    style_id,
                });
                return Ok(generated_default(style_type, fallbacks));
            }
            ClientStyle::MissingClient => {
                fallbacks.push(Fallback::ClientMissing { client_id });
            }
            ClientStyle::Unset => {
                fallbacks.push(Fallback::ClientStyleUnset {
                    client_id,
                    style_type,
                });
            }
        }
    }

    match store.style(style_type, 0)? {
        Some(style) => Ok(StyleResolution {
            style,
            style_type,
            style_id: Some(0),
            resolved_from: ResolvedFrom::StyleZero,
            fallbacks,
        }),
        None => {
            fallbacks.push(Fallback::StyleZeroMissing { style_type });
            Ok(generated_default(style_type, fallbacks))
        }
    }
}

/// The reference's in-code default when no row can be found.
pub fn generated_default(style_type: StyleType, fallbacks: Vec<Fallback>) -> StyleResolution {
    let (prefix, suffix) = match style_type {
        StyleType::Timestamp => ("(".to_string(), ")".to_string()),
        StyleType::Unclear => ("[Unclear ".to_string(), "]".to_string()),
        other => (format!("({other} "), ")".to_string()),
    };

    StyleResolution {
        style: StampStyle {
            prefix,
            suffix,
            delimiter: ":".to_string(),
            weight: "Normal".to_string(),
            slant: "Normal".to_string(),
            underline: "Normal".to_string(),
            font: String::new(),
            fontsize: 0,
            textcolour: String::new(),
            bgcolour: String::new(),
            format: 0,
            hmformat: 0,
            precision: 1,
        },
        style_type,
        style_id: None,
        resolved_from: ResolvedFrom::GeneratedDefault,
        fallbacks,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct MemoryStore {
        styles: HashMap<(StyleType, i64), StampStyle>,
        client_styles: HashMap<(i64, StyleType), i64>,
        missing_clients: Vec<i64>,
    }

    impl MemoryStore {
        fn with_style(mut self, style_type: StyleType, style_id: i64, prefix: &str) -> Self {
            self.styles.insert(
                (style_type, style_id),
                StampStyle {
                    prefix: prefix.to_string(),
                    suffix: ")".to_string(),
                    delimiter: ":".to_string(),
                    weight: "Normal".to_string(),
                    slant: "Normal".to_string(),
                    underline: "Normal".to_string(),
                    font: String::new(),
                    fontsize: 0,
                    textcolour: String::new(),
                    bgcolour: String::new(),
                    format: 0,
                    hmformat: 0,
                    precision: 1,
                },
            );
            self
        }

        fn with_client_style(
            mut self,
            client_id: i64,
            style_type: StyleType,
            style_id: i64,
        ) -> Self {
            self.client_styles.insert((client_id, style_type), style_id);
            self
        }
    }

    impl StyleStore for MemoryStore {
        fn style(
            &self,
            style_type: StyleType,
            style_id: i64,
        ) -> Result<Option<StampStyle>, StoreError> {
            Ok(self.styles.get(&(style_type, style_id)).cloned())
        }

        fn client_style(
            &self,
            client_id: i64,
            style_type: StyleType,
        ) -> Result<ClientStyle, StoreError> {
            if self.missing_clients.contains(&client_id) {
                return Ok(ClientStyle::MissingClient);
            }
            // Mirror the reference's Unclearends -> Unclear column lock.
            let column_type = match style_type {
                StyleType::Unclearends => StyleType::Unclear,
                other => other,
            };
            Ok(match self.client_styles.get(&(client_id, column_type)) {
                Some(style_id) => ClientStyle::StyleId(*style_id),
                None => ClientStyle::Unset,
            })
        }
    }

    fn style_type_of(kind: StampKind) -> StyleType {
        kind.style_type()
    }

    #[test]
    fn override_wins_without_fallback() {
        let store = MemoryStore::default()
            .with_style(StyleType::Timestamp, 3, "override")
            .with_style(StyleType::Timestamp, 0, "zero");
        let resolved = resolve_style(&store, StyleType::Timestamp, 3, Some(1)).expect("resolve");

        assert_eq!(resolved.style.prefix, "override");
        assert_eq!(resolved.resolved_from, ResolvedFrom::Override);
        assert_eq!(resolved.style_id, Some(3));
        assert!(resolved.fallbacks.is_empty());
    }

    #[test]
    fn missing_override_falls_back_to_client_style() {
        let store = MemoryStore::default()
            .with_style(StyleType::Timestamp, 2, "client")
            .with_style(StyleType::Timestamp, 0, "zero")
            .with_client_style(1, StyleType::Timestamp, 2);
        let resolved = resolve_style(&store, StyleType::Timestamp, 9, Some(1)).expect("resolve");

        assert_eq!(resolved.style.prefix, "client");
        assert_eq!(resolved.resolved_from, ResolvedFrom::Client);
        assert_eq!(
            resolved.fallbacks,
            vec![Fallback::OverrideMissing {
                style_type: StyleType::Timestamp,
                style_id: 9
            }]
        );
    }

    #[test]
    fn missing_override_without_client_falls_back_to_style_zero() {
        let store = MemoryStore::default().with_style(StyleType::Timestamp, 0, "zero");
        let resolved = resolve_style(&store, StyleType::Timestamp, 9, None).expect("resolve");

        assert_eq!(resolved.style.prefix, "zero");
        assert_eq!(resolved.resolved_from, ResolvedFrom::StyleZero);
        assert_eq!(resolved.style_id, Some(0));
        assert_eq!(
            resolved.fallbacks,
            vec![Fallback::OverrideMissing {
                style_type: StyleType::Timestamp,
                style_id: 9
            }]
        );
    }

    #[test]
    fn missing_client_falls_back_to_style_zero() {
        let store = MemoryStore::default().with_style(StyleType::Timestamp, 0, "zero");
        let mut store = store;
        store.missing_clients.push(7);
        let resolved = resolve_style(&store, StyleType::Timestamp, 0, Some(7)).expect("resolve");

        assert_eq!(resolved.style.prefix, "zero");
        assert_eq!(resolved.resolved_from, ResolvedFrom::StyleZero);
        assert_eq!(
            resolved.fallbacks,
            vec![Fallback::ClientMissing { client_id: 7 }]
        );
    }

    #[test]
    fn client_zero_is_the_no_client_sentinel() {
        let store = MemoryStore::default().with_style(StyleType::Timestamp, 0, "zero");
        let resolved = resolve_style(&store, StyleType::Timestamp, 0, Some(0)).expect("resolve");

        assert_eq!(resolved.resolved_from, ResolvedFrom::StyleZero);
        assert!(resolved.fallbacks.is_empty());
    }

    #[test]
    fn unset_client_style_falls_back_to_style_zero_and_reports_it() {
        let store = MemoryStore::default().with_style(StyleType::Timestamp, 0, "zero");
        // Client 2 exists (it is not in `missing_clients`) but has no entry.
        let resolved = resolve_style(&store, StyleType::Timestamp, 0, Some(2)).expect("resolve");

        assert_eq!(resolved.resolved_from, ResolvedFrom::StyleZero);
        assert_eq!(
            resolved.fallbacks,
            vec![Fallback::ClientStyleUnset {
                client_id: 2,
                style_type: StyleType::Timestamp
            }]
        );
    }

    #[test]
    fn missing_client_style_row_goes_straight_to_generated_default() {
        // The reference does not retry style 0 when a client row exists and
        // points at a deleted style row.
        let store = MemoryStore::default()
            .with_style(StyleType::Unclear, 0, "zero")
            .with_client_style(1, StyleType::Unclear, 4);
        let resolved = resolve_style(&store, StyleType::Unclear, 0, Some(1)).expect("resolve");

        assert_eq!(resolved.resolved_from, ResolvedFrom::GeneratedDefault);
        assert_eq!(resolved.style.prefix, "[Unclear ");
        assert_eq!(
            resolved.fallbacks,
            vec![Fallback::ClientStyleMissing {
                style_type: StyleType::Unclear,
                style_id: 4
            }]
        );
    }

    #[test]
    fn missing_style_zero_uses_generated_default() {
        let store = MemoryStore::default();
        let resolved = resolve_style(&store, StyleType::User1, 0, None).expect("resolve");

        assert_eq!(resolved.resolved_from, ResolvedFrom::GeneratedDefault);
        assert_eq!(resolved.style.prefix, "(User1 ");
        assert_eq!(resolved.style.suffix, ")");
        assert_eq!(resolved.style.delimiter, ":");
        assert_eq!(resolved.style.weight, "Normal");
        assert_eq!(resolved.style.slant, "Normal");
        assert_eq!(resolved.style.underline, "Normal");
        assert_eq!(resolved.style.font, "");
        assert_eq!(resolved.style.fontsize, 0);
        assert_eq!(resolved.style.format, 0);
        assert_eq!(resolved.style.hmformat, 0);
        assert_eq!(resolved.style.precision, 1);
        assert_eq!(
            resolved.fallbacks,
            vec![Fallback::StyleZeroMissing {
                style_type: StyleType::User1
            }]
        );
    }

    #[test]
    fn unclearends_reads_the_unclear_client_column() {
        let store = MemoryStore::default()
            .with_style(StyleType::Unclearends, 5, "unclearends")
            .with_client_style(1, StyleType::Unclear, 5)
            .with_client_style(1, StyleType::Unclearends, 6);
        let resolved = resolve_style(&store, StyleType::Unclearends, 0, Some(1)).expect("resolve");

        assert_eq!(resolved.style.prefix, "unclearends");
        assert_eq!(resolved.style_id, Some(5));
    }

    #[test]
    fn request_kinds_map_to_the_reference_style_types() {
        for kind in [
            StampKind::Standard,
            StampKind::Bookmark,
            StampKind::Comment,
            StampKind::Table,
            StampKind::OnScreenDisplay,
        ] {
            assert_eq!(style_type_of(kind), StyleType::Timestamp);
        }
        assert_eq!(style_type_of(StampKind::Unclear), StyleType::Unclear);
        assert_eq!(
            style_type_of(StampKind::Unclearends),
            StyleType::Unclearends
        );
        assert_eq!(style_type_of(StampKind::User1), StyleType::User1);
        assert_eq!(style_type_of(StampKind::User2), StyleType::User2);
        assert_eq!(style_type_of(StampKind::User3), StyleType::User3);
    }

    #[test]
    fn only_on_screen_display_applies_the_timecode_offset() {
        assert!(StampKind::OnScreenDisplay.applies_timecode_offset());
        for kind in [
            StampKind::Standard,
            StampKind::Unclear,
            StampKind::Unclearends,
            StampKind::User1,
            StampKind::User2,
            StampKind::User3,
            StampKind::Bookmark,
            StampKind::Comment,
            StampKind::Table,
        ] {
            assert!(!kind.applies_timecode_offset(), "{kind}");
        }
    }
}
