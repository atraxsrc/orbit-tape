use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::chart::kline::ChartSettings;

use super::{WindowSpec, pane::Pane};

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Dashboard {
    #[serde(deserialize_with = "deserialize_pane", default)]
    pub pane: Pane,
    #[serde(deserialize_with = "deserialize_popouts", default)]
    pub popout: Vec<(Pane, WindowSpec)>,
    #[serde(default)]
    pub chart_settings: ChartSettings,
}

fn deserialize_pane<'de, D>(deserializer: D) -> Result<Pane, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    deserialize_normalized_pane(normalize_pane(value)).map_err(serde::de::Error::custom)
}

fn deserialize_popouts<'de, D>(deserializer: D) -> Result<Vec<(Pane, WindowSpec)>, D::Error>
where
    D: Deserializer<'de>,
{
    let popouts = Vec::<(Value, WindowSpec)>::deserialize(deserializer)?;

    popouts
        .into_iter()
        .map(|(pane, window)| {
            deserialize_normalized_pane(normalize_pane(pane))
                .map(|pane| (pane, window))
                .map_err(serde::de::Error::custom)
        })
        .collect()
}

fn normalize_pane(mut value: Value) -> Value {
    if let Some(split) = value.get_mut("Split").and_then(Value::as_object_mut) {
        for child_name in ["a", "b"] {
            if let Some(child) = split.remove(child_name) {
                split.insert(child_name.to_string(), normalize_pane(child));
            }
        }
    }

    if serde_json::from_value::<Pane>(value.clone()).is_ok() {
        value
    } else {
        starter_pane(&value)
    }
}

fn deserialize_normalized_pane(value: Value) -> Result<Pane, serde_json::Error> {
    serde_json::from_value(value)
}

fn starter_pane(value: &Value) -> Value {
    let link_group = value
        .as_object()
        .and_then(|object| object.values().next())
        .and_then(Value::as_object)
        .and_then(|payload| payload.get("link_group"))
        .cloned()
        .unwrap_or(Value::Null);

    serde_json::json!({
        "Starter": {
            "link_group": link_group,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::pane::LinkGroup;

    #[test]
    fn watchlist_pane_round_trips_with_its_link_group() {
        let dashboard = Dashboard {
            pane: Pane::Split {
                axis: super::super::pane::Axis::Vertical,
                ratio: 0.7,
                a: Box::new(Pane::Starter { link_group: None }),
                b: Box::new(Pane::Watchlist {
                    link_group: Some(LinkGroup::B),
                }),
            },
            ..Dashboard::default()
        };
        let json = serde_json::to_string(&dashboard).unwrap();
        assert!(json.contains(r#""Watchlist":{"link_group":"B"}"#), "{json}");

        let loaded: Dashboard = serde_json::from_str(&json).unwrap();
        let Pane::Split { b, .. } = loaded.pane else {
            panic!("split expected");
        };
        assert!(matches!(
            *b,
            Pane::Watchlist {
                link_group: Some(LinkGroup::B)
            }
        ));
    }

    #[test]
    fn report_pane_round_trips() {
        let dashboard = Dashboard {
            pane: Pane::Report { link_group: None },
            ..Dashboard::default()
        };
        let json = serde_json::to_string(&dashboard).unwrap();
        assert!(json.contains(r#""Report":{"link_group":null}"#), "{json}");
        let loaded: Dashboard = serde_json::from_str(&json).unwrap();
        assert!(matches!(loaded.pane, Pane::Report { link_group: None }));
    }

    #[test]
    fn unknown_pane_kind_loads_as_starter_keeping_its_link_group() {
        // What a version without the watchlist pane does with one, and what
        // this one does with a pane kind from a newer version.
        let json = r#"{"pane":{"Split":{"axis":"Vertical","ratio":0.5,
            "a":{"Starter":{"link_group":null}},
            "b":{"FuturePane":{"link_group":"C"}}}}}"#;
        let loaded: Dashboard = serde_json::from_str(json).unwrap();
        let Pane::Split { b, .. } = loaded.pane else {
            panic!("split expected");
        };
        assert!(matches!(
            *b,
            Pane::Starter {
                link_group: Some(LinkGroup::C)
            }
        ));
    }
}
