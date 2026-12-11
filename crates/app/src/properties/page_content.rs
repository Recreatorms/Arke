//! Data exchanged with the Windows properties helper. The UI never receives an HWND.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Section {
    pub title: String,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Row {
    Text(String),
    Field(String, String),
    Actions(Vec<Action>),
    Check(Action, bool),
    Choices {
        id: i32,
        selected: Option<usize>,
        labels: Vec<String>,
    },
    Table {
        id: i32,
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
        selected: Option<usize>,
    },
    Rights {
        allow: String,
        deny: String,
        entries: Vec<(String, bool, bool)>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Action {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Interaction {
    Press(i32),
    Select {
        id: i32,
        index: usize,
        label: String,
    },
}
