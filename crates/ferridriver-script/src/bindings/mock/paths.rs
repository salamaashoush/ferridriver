//! Which files a mock may read under the permissions of the realm.

use std::path::{Path, PathBuf};

use rquickjs::Ctx;

use crate::bindings::convert::{readable, writable};

/// Validate all inline YAML/JSON and filesystem inputs passed to `routeMock`
/// when the realm has restricted filesystem read permissions.
pub(super) fn validate_route_mock_inputs(
  ctx: &Ctx<'_>,
  yaml: Option<&str>,
  json: Option<&str>,
  dir: Option<&Path>,
  path: Option<&Path>,
  file: Option<&Path>,
  files: &[PathBuf],
) -> rquickjs::Result<()> {
  if let Some(yaml_str) = yaml
    && let Ok(collection) = ferrimock::config::MockCollectionConfig::from_yaml(yaml_str)
  {
    validate_collection_paths(ctx, &collection, None)?;
  }
  if let Some(json_str) = json
    && let Ok(collection) = ferrimock::config::MockCollectionConfig::from_json(json_str)
  {
    validate_collection_paths(ctx, &collection, None)?;
  }
  for candidate in [dir, path, file].into_iter().flatten() {
    validate_mock_path_tree(ctx, candidate)?;
  }
  for entry in files {
    validate_mock_path_tree(ctx, entry)?;
  }
  Ok(())
}

/// Whether this realm has restricted filesystem read permissions.
pub(super) fn is_read_restricted(ctx: &Ctx<'_>) -> bool {
  let Some(container) = ferrijs_std::permissions::container(ctx) else {
    return false;
  };
  let perms = container.permissions();
  !(perms.read.is_all() && perms.deny.read.is_empty())
}

/// Whether this realm runs under any sandbox restriction on filesystem,
/// network, or process execution (disabling automatic `.js`/`.ts` mock script
/// loading inside directories).
pub(super) fn is_sandboxed(ctx: &Ctx<'_>) -> bool {
  let Some(container) = ferrijs_std::permissions::container(ctx) else {
    return false;
  };
  let perms = container.permissions();
  !(perms.read.is_all()
    && perms.deny.read.is_empty()
    && perms.write.is_all()
    && perms.deny.write.is_empty()
    && perms.net.is_all()
    && perms.deny.net.is_empty()
    && perms.run.is_all()
    && perms.deny.run.is_empty())
}

fn resolve_collection_ref(base_dir: Option<&Path>, raw: &str) -> PathBuf {
  let p = Path::new(raw);
  if p.is_absolute() {
    p.to_path_buf()
  } else if let Some(dir) = base_dir {
    dir.join(p)
  } else {
    p.to_path_buf()
  }
}

fn check_response_paths(
  ctx: &Ctx<'_>,
  base_dir: Option<&Path>,
  resp: &ferrimock::config::ResponseConfig,
) -> rquickjs::Result<()> {
  if let ferrimock::config::ResponseConfig::Structured {
    file, template_file, ..
  } = resp
  {
    if let Some(f) = file {
      let resolved = resolve_collection_ref(base_dir, f);
      readable(ctx, &resolved)?;
    }
    if let Some(tf) = template_file {
      let resolved = resolve_collection_ref(base_dir, tf);
      readable(ctx, &resolved)?;
    }
  }
  Ok(())
}

/// Validate every filesystem path referenced inside a parsed `ferrimock`
/// collection (`response.file`, `response.template_file`, `states`,
/// `on_conflict`, `serve.schema`, `world.schemas`, `world.persistence`)
/// against the realm's permissions before `ferrimock` loads any of them.
fn validate_collection_paths(
  ctx: &Ctx<'_>,
  collection: &ferrimock::config::MockCollectionConfig,
  base_dir: Option<&Path>,
) -> rquickjs::Result<()> {
  for mock in &collection.mocks {
    if let Some(ref resp) = mock.response_config {
      check_response_paths(ctx, base_dir, resp)?;
    }
    if let Some(ref states) = mock.states {
      for resp in states.values() {
        check_response_paths(ctx, base_dir, resp)?;
      }
    }
    if let Some(ref on_conflict) = mock.on_conflict {
      check_response_paths(ctx, base_dir, on_conflict)?;
    }
    if let Some(ref serve) = mock.serve
      && let Some(schema) = serve.schema()
    {
      let resolved = resolve_collection_ref(base_dir, schema);
      readable(ctx, &resolved)?;
    }
  }
  if let Some(ref world) = collection.world {
    for schema in &world.schemas {
      let resolved = resolve_collection_ref(base_dir, schema);
      readable(ctx, &resolved)?;
    }
    if let Some(ref persistence) = world.persistence {
      let resolved = resolve_collection_ref(base_dir, persistence);
      readable(ctx, &resolved)?;
      writable(ctx, &resolved)?;
    }
  }
  Ok(())
}

fn validate_collection_file_refs(ctx: &Ctx<'_>, file_path: &Path) -> rquickjs::Result<()> {
  let Some(ext) = file_path.extension().and_then(|e| e.to_str()) else {
    return Ok(());
  };
  let lower = ext.to_ascii_lowercase();
  let Ok(content) = std::fs::read_to_string(file_path) else {
    return Ok(());
  };
  let parsed = match lower.as_str() {
    "yaml" | "yml" => ferrimock::config::MockCollectionConfig::from_yaml(&content).ok(),
    "json" => ferrimock::config::MockCollectionConfig::from_json(&content).ok(),
    _ => None,
  };
  if let Some(collection) = parsed {
    validate_collection_paths(ctx, &collection, file_path.parent())?;
  }
  Ok(())
}

/// Validate a file or directory passed to `routeMock` under a read-restricted
/// realm: verifies canonical targets, rejects symlinks inside loaded
/// directories whose target fails `readable(ctx, ...)`, and checks internal
/// `file:`/`template_file:` references inside YAML/JSON mock files.
fn validate_mock_path_tree(ctx: &Ctx<'_>, root: &Path) -> rquickjs::Result<()> {
  readable(ctx, root)?;
  if let Ok(canonical) = std::fs::canonicalize(root) {
    readable(ctx, &canonical)?;
  }
  let Ok(meta) = std::fs::metadata(root) else {
    return Ok(());
  };
  if meta.is_file() {
    return validate_collection_file_refs(ctx, root);
  }
  if !meta.is_dir() {
    return Ok(());
  }
  let Ok(entries) = std::fs::read_dir(root) else {
    return Ok(());
  };
  for entry in entries.flatten() {
    let entry_path = entry.path();
    readable(ctx, &entry_path)?;
    if let Ok(sym_meta) = std::fs::symlink_metadata(&entry_path)
      && sym_meta.file_type().is_symlink()
    {
      if let Ok(canonical) = std::fs::canonicalize(&entry_path) {
        readable(ctx, &canonical)?;
      } else if let Ok(target) = std::fs::read_link(&entry_path) {
        let resolved = if target.is_absolute() {
          target
        } else {
          entry_path
            .parent()
            .map_or_else(|| target.clone(), |parent| parent.join(&target))
        };
        readable(ctx, &resolved)?;
      }
    }
    if entry_path.is_file() {
      validate_collection_file_refs(ctx, &entry_path)?;
    }
  }
  Ok(())
}
