use pathdiff::diff_paths;
use std::{
    env,
    path::{Component, Path, PathBuf},
};

// Converts `path` to a path relative to `CARGO_MANIFEST_DIR` when possible.
//
// Relative inputs are first interpreted as `CARGO_MANIFEST_DIR/<path>`.
// Absolute inputs are used as-is.
//
// If a relative path from `CARGO_MANIFEST_DIR` can be computed, it is
// returned; otherwise the original absolute path is returned unchanged.
pub fn make_path_relative_to_manifest(path: impl AsRef<Path>) -> PathBuf {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());

    let abs_path = if path.as_ref().is_absolute() {
        normalize_path(path)
    } else {
        join_paths_lexically(&manifest_dir, path)
    };

    let rel_path = diff_paths(&abs_path, &manifest_dir).unwrap_or(abs_path);

    if rel_path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rel_path
    }
}

// Normalizes a path by processing its components lexically.
// Collapses repeated separators, removes '.' component and
// handles '..' by popping one previously collected component when possible.
pub fn normalize_path(path: impl AsRef<Path>) -> PathBuf {
    path.as_ref()
        .components()
        .fold(PathBuf::new(), |mut acc, comp| {
            match comp {
                Component::ParentDir => {
                    acc.pop();
                }
                Component::CurDir => {}
                other => acc.push(other.as_os_str()),
            }
            acc
        })
}

// Joins `base` with `relative` and normalizes components lexically.
pub fn join_paths_lexically(base_dir: impl AsRef<Path>, relative: impl AsRef<Path>) -> PathBuf {
    normalize_path(base_dir.as_ref().join(relative.as_ref()))
}

fn starts_with_parent(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::ParentDir))
}

// Make an output path for a source file, placing it under `out_dir` and changing the extension.
pub fn make_output_path(base_dir: &Path, src: &Path, out_dir: &Path, extension: &str) -> PathBuf {
    // If `src` is absolute or starts with `..`, treat it as out-of-tree and
    // place it under `OUT_DIR/__oot/...`.
    let out_of_tree = src.is_absolute() || starts_with_parent(src);

    let subpath = if out_of_tree {
        let abs_path = join_paths_lexically(base_dir, src);

        // Construct a path like `__oot/...`
        let mut path = PathBuf::from("__oot");

        let mut it = abs_path.components();

        // Skip leading components that are common with `base_dir` to
        // avoid unnecessarily long paths for in-tree files.
        for (base_comp, path_comp) in base_dir.components().zip(&mut it) {
            if base_comp != path_comp {
                path.push(path_comp.as_os_str());
                break;
            }
        }

        for comp in it {
            path.push(comp.as_os_str());
        }

        path
    } else {
        src.to_path_buf()
    };

    out_dir.join(subpath).with_extension(extension)
}

pub fn measure_time<T, F>(label: &str, f: F) -> T
where
    F: FnOnce() -> T,
{
    let start_time = std::time::Instant::now();
    let result = f();
    let duration = start_time.elapsed();
    eprintln!("{}: {:.2?}", label, duration);
    result
}
