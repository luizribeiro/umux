use serde::{Deserialize, Serialize};

use super::{SessionView, Window};

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Layout {
    Pane { block_id: String },
    Branch { split: Box<Split> },
}

#[derive(Deserialize)]
pub(super) struct Split {
    pub(super) direction: Axis,
    pub(super) ratio: f64,
    pub(super) before: Layout,
    pub(super) after: Layout,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Axis {
    Horizontal,
    Vertical,
    #[serde(other)]
    Unknown,
}

impl Layout {
    pub(super) fn pane(&self) -> Option<&str> {
        match self {
            Self::Pane { block_id } => Some(block_id),
            Self::Branch { .. } => None,
        }
    }

    pub(super) fn contains(&self, block: &str) -> bool {
        match self {
            Self::Pane { block_id } => block_id == block,
            Self::Branch { split } => split.before.contains(block) || split.after.contains(block),
        }
    }

    fn wholly_managed(&self, managed: &[&str]) -> bool {
        match self {
            Self::Pane { block_id } => managed.contains(&block_id.as_str()),
            Self::Branch { split } => {
                split.before.wholly_managed(managed) && split.after.wholly_managed(managed)
            }
        }
    }

    fn managed_region(&self, managed: &[&str]) -> Option<&Self> {
        if !managed.iter().all(|block| self.contains(block)) {
            return None;
        }
        match self {
            Self::Pane { .. } => Some(self),
            Self::Branch { split } => split
                .before
                .managed_region(managed)
                .or_else(|| split.after.managed_region(managed))
                .or_else(|| self.wholly_managed(managed).then_some(self)),
        }
    }
}

impl SessionView {
    pub(super) fn managed_region(&self, managed: &[&str]) -> Option<(&Window, &Layout)> {
        if managed.is_empty() {
            return None;
        }
        self.windows().find_map(|window| {
            window.layers.iter().flatten().find_map(|layer| {
                if layer.kind.as_deref() != Some("tiled") {
                    return None;
                }
                let layout = layer.layout.as_ref()?.managed_region(managed)?;
                Some((window, layout))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rex::decode;

    #[test]
    fn scopes_to_the_smallest_tiled_subtree_without_foreign_panes() {
        let view: SessionView = decode(
            br#"{"revision":14,"windows":[
          {"window_id":"main","layers":[
            {"kind":"tiled","layout":{"split":{"direction":"horizontal","ratio":0.7,
              "before":{"split":{"direction":"vertical","ratio":0.5,
                "before":{"block_id":"editor"},"after":{"block_id":"preview"}}},
              "after":{"block_id":"shell"}}}},
            {"kind":"floating","layout":{"block_id":"float"}}
          ]},
          {"window_id":"other","layers":[{"kind":"tiled","layout":{"block_id":"other"}}]}
        ]}"#,
        )
        .unwrap();
        let (window, region) = view.managed_region(&["editor", "preview"]).unwrap();
        assert_eq!(window.window_id, "main");
        assert!(!region.contains("shell"));
        let (_, launch) = view.managed_region(&["editor"]).unwrap();
        assert_eq!(launch.pane(), Some("editor"));
        assert!(view.managed_region(&["editor", "shell"]).is_none());
        assert!(view.managed_region(&["editor", "other"]).is_none());
        assert!(view.managed_region(&["float"]).is_none());
        assert!(view.managed_region(&["missing"]).is_none());
        assert!(view.managed_region(&[]).is_none());
    }
}
