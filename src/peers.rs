//! Peer dependencies.
//!
//! A peer is provided by the consumer, not by the package itself: React plugins expect
//! the project's `react`, ESLint configs expect its `eslint`. netc links each package's
//! missing peers into that package's own `node_modules`, which is where Node's
//! resolution finds them from the package's real path inside the store.
//!
//! Peers marked optional in `peerDependenciesMeta` are left to the consumer, and a
//! peer that a regular dependency already provides is not linked twice: one
//! `node_modules` directory cannot resolve two versions of the same name.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use serde::Deserialize;

use crate::registry::{PeerMeta, VersionMeta};
use crate::util;

/// The peer fields of a package manifest.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PeerRequirements {
    #[serde(default, rename = "peerDependencies")]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "peerDependenciesMeta")]
    pub meta: BTreeMap<String, PeerMeta>,
}

impl From<&VersionMeta> for PeerRequirements {
    fn from(meta: &VersionMeta) -> Self {
        Self {
            dependencies: meta.peer_dependencies.clone(),
            meta: meta.peer_dependencies_meta.clone(),
        }
    }
}

impl PeerRequirements {
    /// Reads the peer fields of an extracted package's own package.json. Used to
    /// complete store entries installed before peers were handled.
    pub fn from_package(dir: &Path) -> Result<Self> {
        Ok(util::read_json_opt(&dir.join("package.json"))?.unwrap_or_default())
    }
}

/// The peers that have to be installed, in name order.
pub fn required(
    requirements: &PeerRequirements,
    provided: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    requirements
        .dependencies
        .iter()
        .filter(|(name, range)| {
            !range.trim().is_empty()
                && !requirements
                    .meta
                    .get(*name)
                    .map(|meta| meta.optional)
                    .unwrap_or(false)
                && !provided.contains_key(*name)
        })
        .map(|(name, range)| (name.clone(), range.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requirements(peers: &[(&str, &str)], optional: &[&str]) -> PeerRequirements {
        PeerRequirements {
            dependencies: peers
                .iter()
                .map(|(name, range)| (name.to_string(), range.to_string()))
                .collect(),
            meta: optional
                .iter()
                .map(|name| (name.to_string(), PeerMeta { optional: true }))
                .collect(),
        }
    }

    fn provided(names: &[(&str, &str)]) -> BTreeMap<String, String> {
        names
            .iter()
            .map(|(name, version)| (name.to_string(), version.to_string()))
            .collect()
    }

    fn names(peers: &[(String, String)]) -> Vec<&str> {
        peers.iter().map(|(name, _)| name.as_str()).collect()
    }

    #[test]
    fn installs_every_peer_when_nothing_provides_them() {
        let requirements = requirements(&[("react", "^18.0.0"), ("react-dom", "^18.0.0")], &[]);
        let peers = required(&requirements, &BTreeMap::new());
        assert_eq!(names(&peers), vec!["react", "react-dom"]);
        assert_eq!(peers[0].1, "^18.0.0");
    }

    #[test]
    fn skips_optional_peers() {
        let requirements =
            requirements(&[("typescript", ">=4"), ("eslint", "^9")], &["typescript"]);
        let peers = required(&requirements, &BTreeMap::new());
        assert_eq!(names(&peers), vec!["eslint"]);
    }

    #[test]
    fn skips_peers_already_provided_by_a_dependency() {
        let requirements = requirements(&[("react", "^18.0.0"), ("react-dom", "^18.0.0")], &[]);
        let peers = required(&requirements, &provided(&[("react", "18.2.0")]));
        assert_eq!(names(&peers), vec!["react-dom"]);
    }

    #[test]
    fn ignores_blank_ranges() {
        let requirements = requirements(&[("react", "  "), ("eslint", "^9")], &[]);
        let peers = required(&requirements, &BTreeMap::new());
        assert_eq!(names(&peers), vec!["eslint"]);
    }

    #[test]
    fn empty_requirements_need_nothing() {
        assert!(required(&PeerRequirements::default(), &BTreeMap::new()).is_empty());
    }

    #[test]
    fn reads_peers_and_optional_meta_from_package_json() {
        let dir = std::env::temp_dir().join(format!("netc-peers-{}", std::process::id()));
        let _ = util::remove_path(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{
                "name": "plugin",
                "peerDependencies": {"react": ">=17", "typescript": ">=4"},
                "peerDependenciesMeta": {"typescript": {"optional": true}}
            }"#,
        )
        .unwrap();

        let requirements = PeerRequirements::from_package(&dir).unwrap();
        let peers = required(&requirements, &BTreeMap::new());
        assert_eq!(names(&peers), vec!["react"]);
        let _ = util::remove_path(&dir);
    }

    #[test]
    fn version_metadata_feeds_the_requirements() {
        let meta: VersionMeta = serde_json::from_str(
            r#"{
                "name": "plugin",
                "version": "1.0.0",
                "peerDependencies": {"eslint": "^9"},
                "peerDependenciesMeta": {"eslint": {"optional": false}}
            }"#,
        )
        .unwrap();
        let peers = required(&PeerRequirements::from(&meta), &BTreeMap::new());
        assert_eq!(names(&peers), vec!["eslint"]);
    }
}
