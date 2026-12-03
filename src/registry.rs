//! Talking to an npm-compatible registry: metadata (cached on disk), version
//! resolution through semver ranges, and tarball downloads verified by integrity.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _, Result};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use crate::config::{Context, META_TTL_SECS};
use crate::util;

const USER_AGENT: &str = concat!("netc/", env!("CARGO_PKG_VERSION"), " (device store)");
const ACCEPT: &str = "application/vnd.npm.install-v1+json";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Packument {
    #[serde(default)]
    pub versions: BTreeMap<String, VersionMeta>,
    #[serde(default, rename = "dist-tags")]
    pub dist_tags: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VersionMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "optionalDependencies")]
    pub optional_dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "peerDependencies")]
    pub peer_dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "peerDependenciesMeta")]
    pub peer_dependencies_meta: BTreeMap<String, PeerMeta>,
    #[serde(default)]
    pub os: Vec<String>,
    #[serde(default)]
    pub cpu: Vec<String>,
    #[serde(default)]
    pub libc: Vec<String>,
    #[serde(default)]
    pub bin: Option<BinField>,
    #[serde(default)]
    pub license: Option<serde_json::Value>,
    #[serde(default)]
    pub dist: Option<Dist>,
    #[serde(default)]
    pub deprecated: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct PeerMeta {
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum BinField {
    Single(String),
    Map(BTreeMap<String, String>),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Dist {
    #[serde(default)]
    pub tarball: Option<String>,
    #[serde(default)]
    pub integrity: Option<String>,
    #[serde(default)]
    pub shasum: Option<String>,
}

pub struct Tarball {
    pub path: PathBuf,
    pub cached: bool,
}

fn slug(name: &str) -> String {
    name.replace('/', "+")
}

fn encode_name(name: &str) -> String {
    name.replace('%', "%25").replace('/', "%2F")
}

fn http_get(url: &str, accept: Option<&str>, timeout_secs: u64) -> Result<Vec<u8>> {
    let mut last_error = String::new();
    for attempt in 0..3u32 {
        let mut request = ureq::get(url)
            .set("user-agent", USER_AGENT)
            .timeout(Duration::from_secs(timeout_secs));
        if let Some(accept) = accept {
            request = request.set("accept", accept);
        }
        match request.call() {
            Ok(response) => {
                let mut buffer = Vec::new();
                response
                    .into_reader()
                    .read_to_end(&mut buffer)
                    .with_context(|| format!("reading response from {url}"))?;
                return Ok(buffer);
            }
            Err(ureq::Error::Status(404, _)) => {
                bail!("{url} was not found on the registry (404)")
            }
            Err(err) => {
                last_error = err.to_string();
                if attempt < 2 {
                    util::sleep_ms(400 * (attempt as u64 + 1));
                }
            }
        }
    }
    Err(anyhow!("request to {url} failed: {last_error}"))
}

/// Registry metadata for one package, cached in the store for a few minutes.
pub fn packument(context: &Context, name: &str, refresh: bool) -> Result<Packument> {
    let path = context.index_dir.join(format!("{}.json", slug(name)));
    let fresh = !refresh
        && fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .map(|age| age.as_secs() < META_TTL_SECS)
            .unwrap_or(false);

    if fresh && !context.offline {
        if let Ok(document) = util::read_json::<Packument>(&path) {
            return Ok(document);
        }
    }

    if context.offline {
        return util::read_json(&path)
            .with_context(|| format!("offline mode: no cached registry metadata for {name}"));
    }

    let url = format!(
        "{}/{}",
        context.registry.trim_end_matches('/'),
        encode_name(name)
    );

    match http_get(&url, Some(ACCEPT), 45) {
        Ok(bytes) => {
            let document: Packument = serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing registry metadata for {name}"))?;
            let _ = util::write_json(&path, &document);
            Ok(document)
        }
        Err(error) => {
            if let Ok(document) = util::read_json::<Packument>(&path) {
                eprintln!(
                    "{} using cached metadata for {name} ({error})",
                    util::yellow("netc: warn:")
                );
                Ok(document)
            } else {
                Err(error)
            }
        }
    }
}

/// Picks the highest version matching `range` and returns its manifest.
pub fn resolve(context: &Context, name: &str, range: &str) -> Result<(String, VersionMeta)> {
    let document = packument(context, name, false)?;
    let requested = range.trim();
    let requested = if requested.is_empty() {
        "latest"
    } else {
        requested
    };

    if requested == "latest" || requested == "*" {
        if let Some(latest) = document.dist_tags.get("latest") {
            if let Some(meta) = document.versions.get(latest) {
                return Ok((latest.clone(), meta.clone()));
            }
        }
    }

    let requirement = VersionReq::parse(requested)
        .with_context(|| format!("invalid version range \"{requested}\" for {name}"))?;

    let mut best: Option<(Version, &VersionMeta)> = None;
    for (raw_version, meta) in &document.versions {
        let Ok(version) = Version::parse(raw_version) else {
            continue;
        };
        if !requirement.matches(&version) {
            continue;
        }
        let better = match &best {
            Some((current, _)) => version > *current,
            None => true,
        };
        if better {
            best = Some((version, meta));
        }
    }

    if let Some((version, meta)) = best {
        return Ok((version.to_string(), meta.clone()));
    }

    if let Some(latest) = document.dist_tags.get("latest") {
        if let (Ok(version), Some(meta)) = (Version::parse(latest), document.versions.get(latest)) {
            if requirement.matches(&version) {
                return Ok((latest.clone(), meta.clone()));
            }
        }
    }

    bail!(
        "no version of {name} matches \"{requested}\" (known versions: {})",
        document.versions.len()
    )
}

/// Exact manifest lookup, used when installing a version that the lockfile pinned.
pub fn manifest(context: &Context, name: &str, version: &str) -> Result<VersionMeta> {
    let document = packument(context, name, false)?;
    document
        .versions
        .get(version)
        .cloned()
        .ok_or_else(|| anyhow!("version {version} of {name} is not published on the registry"))
}

/// Downloads (or reuses) the tarball for a package version.
pub fn tarball(context: &Context, meta: &VersionMeta) -> Result<Tarball> {
    let dist = meta
        .dist
        .as_ref()
        .ok_or_else(|| anyhow!("{}@{} has no dist information", meta.name, meta.version))?;
    let url = dist
        .tarball
        .as_deref()
        .ok_or_else(|| anyhow!("{}@{} has no tarball url", meta.name, meta.version))?;

    let key = match dist.integrity.as_deref() {
        Some(integrity) => util::digest_hex(integrity),
        None => util::digest_hex(url),
    };
    let file = context.cache_dir.join(format!("{key}.tgz"));

    if !context.force {
        if let Ok(metadata) = fs::metadata(&file) {
            if metadata.len() > 0 {
                return Ok(Tarball {
                    path: file,
                    cached: true,
                });
            }
        }
    }

    if context.offline {
        bail!(
            "offline mode: {}@{} is not in the device store yet",
            meta.name,
            meta.version
        );
    }

    let data = http_get(url, None, 120)?;

    if let Some(integrity) = &dist.integrity {
        if !util::verify_integrity(&data, integrity) {
            bail!(
                "integrity check failed for {}@{} (expected {integrity})",
                meta.name,
                meta.version
            );
        }
    } else if let Some(expected) = &dist.shasum {
        let actual = util::sha1_hex(&data);
        if !actual.eq_ignore_ascii_case(expected) {
            bail!("shasum mismatch for {}@{}", meta.name, meta.version);
        }
    }

    fs::create_dir_all(&context.tmp_dir)?;
    let temporary = context
        .tmp_dir
        .join(format!("{key}.{}.tmp", std::process::id()));
    fs::write(&temporary, &data).with_context(|| format!("writing {}", temporary.display()))?;
    if fs::rename(&temporary, &file).is_err() {
        let _ = fs::remove_file(&file);
        fs::rename(&temporary, &file)
            .with_context(|| format!("moving tarball into {}", file.display()))?;
    }

    context
        .stats
        .bytes
        .set(context.stats.bytes.get() + data.len() as u64);
    context
        .stats
        .downloads
        .set(context.stats.downloads.get() + 1);

    Ok(Tarball {
        path: file,
        cached: false,
    })
}

/// Normalises the many shapes of `bin` in a package.json into name -> relative path.
pub fn normalize_bin(name: &str, bin: &Option<BinField>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    match bin {
        None => {}
        Some(BinField::Single(path)) => {
            let base = name.rsplit('/').next().unwrap_or(name).to_string();
            out.insert(base, path.clone());
        }
        Some(BinField::Map(map)) => {
            for (bin_name, path) in map {
                out.insert(bin_name.clone(), path.clone());
            }
        }
    }
    out.retain(|_, path| !path.trim().is_empty());
    out
}
