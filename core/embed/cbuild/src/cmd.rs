use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use globset::Glob;

fn path_matches_filter(path: impl AsRef<Path>, filter: &str) -> bool {
    let path = path.as_ref();
    let normalized_filter = filter.trim_start_matches('/');
    let filter_path = Path::new(normalized_filter);

    let mut filter_components = filter_path.iter();
    let Some(file_filter) = filter_components.next_back() else {
        return false;
    };

    let mut path_components = path.iter();
    let Some(file_name) = path_components.next_back() else {
        return false;
    };

    let file_matcher = match Glob::new(&file_filter.to_string_lossy()) {
        Ok(glob) => glob.compile_matcher(),
        Err(_) => return false,
    };

    if !file_matcher.is_match(file_name.to_string_lossy().as_ref()) {
        return false;
    }

    let filter_dirs = filter_components.collect::<Vec<_>>();
    let path_dirs = path_components.collect::<Vec<_>>();

    if filter_dirs.len() != path_dirs.len() {
        return false;
    }

    filter_dirs
        .iter()
        .zip(path_dirs.iter())
        .all(
            |(filter_dir, path_dir)| match Glob::new(&filter_dir.to_string_lossy()) {
                Ok(glob) => glob
                    .compile_matcher()
                    .is_match(path_dir.to_string_lossy().as_ref()),
                Err(_) => false,
            },
        )
}

fn filter_search_dirs(base: &Path, filter: &str) -> std::io::Result<Vec<PathBuf>> {
    let normalized_filter = filter.trim_start_matches('/');
    let mut search_dirs = vec![base.to_path_buf()];

    if let Some(parent) = Path::new(normalized_filter).parent() {
        for component in parent.iter() {
            let component = component.to_string_lossy();
            if component.is_empty() {
                continue;
            }

            let matcher = match Glob::new(&component) {
                Ok(glob) => glob.compile_matcher(),
                Err(_) => return Ok(Vec::new()),
            };

            let mut next_dirs = Vec::new();

            for dir in search_dirs {
                if !dir.exists() {
                    continue;
                }

                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    let entry_type = entry.file_type()?;
                    if !entry_type.is_dir() {
                        continue;
                    }

                    let entry_name = entry.file_name();
                    let entry_name = entry_name.to_string_lossy();
                    if matcher.is_match(entry_name.as_ref()) {
                        next_dirs.push(entry.path());
                    }
                }
            }

            search_dirs = next_dirs;

            if search_dirs.is_empty() {
                return Ok(Vec::new());
            }
        }
    }

    Ok(search_dirs)
}

#[derive(Default)]
pub struct InputFiles {
    files: Vec<PathBuf>,
}

impl InputFiles {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, base: impl AsRef<Path>, filter: &str) -> std::io::Result<()> {
        let base = base.as_ref();
        let normalized_filter = filter.trim_start_matches('/');
        let search_dirs = filter_search_dirs(base, filter)?;

        for dir in search_dirs {
            if !dir.exists() {
                continue;
            }

            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let entry_type = entry.file_type()?;
                if !entry_type.is_file() {
                    continue;
                }

                let path = entry.path();
                let relative_path = path.strip_prefix(base).map_err(io::Error::other)?;

                if !path_matches_filter(relative_path, normalized_filter) {
                    continue;
                }

                self.files.push(path);
            }
        }

        self.files.sort();
        self.files.dedup();

        Ok(())
    }

    pub fn remove(&mut self, base: impl AsRef<Path>, filter: &str) {
        let base = base.as_ref();
        let normalized_filter = filter.trim_start_matches('/');
        self.files.retain(|path| {
            let Ok(relative_path) = path.strip_prefix(base) else {
                return true;
            };

            !path_matches_filter(relative_path, normalized_filter)
        });
    }

    pub fn as_paths(&self) -> &[PathBuf] {
        &self.files
    }

    pub fn as_path_refs(&self) -> Vec<&Path> {
        self.files.iter().map(PathBuf::as_path).collect()
    }
}

pub fn inputs_newer_than_outputs<I, O>(inputs: &[I], outputs: &[O]) -> bool
where
    I: AsRef<Path>,
    O: AsRef<Path>,
{
    let newest_input = inputs
        .iter()
        .map(AsRef::as_ref)
        .filter_map(|path| fs::metadata(path).ok())
        .filter_map(|meta| meta.modified().ok())
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH);

    let oldest_output = outputs
        .iter()
        .filter_map(|path| fs::metadata(path).ok())
        .filter_map(|meta| meta.modified().ok())
        .min();

    match oldest_output {
        Some(oldest) => newest_input > oldest,
        None => true,
    }
}

// Builds a dependency file path for the given output file.
pub fn create_dep_file_path(output: impl AsRef<Path>) -> PathBuf {
    let mut dep_path = output.as_ref().as_os_str().to_os_string();
    dep_path.push(".dep");
    PathBuf::from(dep_path)
}

pub fn run_with_dep_tracking<I, O, F>(inputs: &[I], outputs: &[O], args: Option<&str>, run_once: F)
where
    I: AsRef<Path>,
    O: AsRef<Path>,
    F: FnOnce(),
{
    if outputs.is_empty() {
        panic!("run_with_dep_tracking requires at least one output file");
    }

    // List program arguments
    let mut dep = String::new();
    dep.push_str("--args--\n");

    if let Some(args) = args {
        dep.push_str(args);
        if !dep.ends_with('\n') {
            dep.push('\n');
        }
    }

    // List inputs for dependency tracking
    dep.push_str("--inputs--\n");
    for input in inputs {
        dep.push_str(&input.as_ref().to_string_lossy());
        dep.push('\n');
    }

    // List outputs for dependency tracking
    dep.push_str("--outputs--\n");
    for output in outputs {
        dep.push_str(&output.as_ref().to_string_lossy());
        dep.push('\n');
    }

    for input in inputs {
        println!("cargo:rerun-if-changed={}", input.as_ref().display());
    }

    let dep_path = create_dep_file_path(outputs[0].as_ref());

    let dep_changed = !matches!(fs::read_to_string(&dep_path), Ok(content) if content == dep);

    let output_missing = outputs.iter().any(|out| !out.as_ref().exists());

    let outputs_stale = inputs_newer_than_outputs(inputs, outputs);

    let should_run = dep_changed || output_missing || outputs_stale;

    if should_run {
        let _ = fs::remove_file(&dep_path);

        if let Some(parent) = dep_path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|_| {
                panic!(
                    "Failed to create dep file directory for {}",
                    parent.display()
                )
            });
        }

        run_once();

        fs::write(&dep_path, dep)
            .unwrap_or_else(|_| panic!("Failed to write dep file to {}", dep_path.display()));
    }
}

// Runs an external tool and tracks its inputs/outputs in a `.dep` file.
// Re-runs when metadata changes, any output is missing, or an input is newer.
pub fn run_cmd<I, O>(cmd: &mut std::process::Command, inputs: &[I], outputs: &[O])
where
    I: AsRef<Path>,
    O: AsRef<Path>,
{
    let program_path = PathBuf::from(cmd.get_program());

    let mut args = String::new();

    args.push_str(&program_path.to_string_lossy());
    args.push('\n');

    for arg in cmd.get_args() {
        args.push_str(&arg.to_string_lossy());
        args.push('\n');
    }

    run_with_dep_tracking(inputs, outputs, Some(args.as_str()), || {
        let cmd_output = cmd
            .output()
            .unwrap_or_else(|_| panic!("Failed to execute {:?}", cmd));

        if !cmd_output.status.success() {
            panic!(
                "external tool failed with status {}\ncmd:\n{:?}\nstdout:\n{}\nstderr:\n{}",
                cmd_output.status,
                cmd.get_args(),
                String::from_utf8_lossy(&cmd_output.stdout),
                String::from_utf8_lossy(&cmd_output.stderr)
            );
        }
    });
}

// Runs an external tool and tracks its inputs/outputs in a `.dep` file.
// Re-runs when metadata changes, any output is missing, or an input is newer.
pub fn run_cmd_grab_stdout<I, O>(cmd: &mut std::process::Command, inputs: &[I], output: O)
where
    I: AsRef<Path>,
    O: AsRef<Path>,
{
    let output_path = output.as_ref().to_path_buf();
    let program_path = PathBuf::from(cmd.get_program());

    let mut args = String::new();

    args.push_str(&program_path.to_string_lossy());
    args.push('\n');

    for arg in cmd.get_args() {
        args.push_str(&arg.to_string_lossy());
        args.push('\n');
    }

    let outputs = [output_path.as_path()];

    run_with_dep_tracking(inputs, &outputs, Some(args.as_str()), || {
        let _ = fs::remove_file(&output_path);

        let cmd_output = cmd
            .output()
            .unwrap_or_else(|_| panic!("Failed to execute {:?}", cmd));

        if !cmd_output.status.success() {
            panic!(
                "external tool failed with status {}\ncmd:\n{:?}\nstdout:\n{}\nstderr:\n{}",
                cmd_output.status,
                cmd.get_args(),
                String::from_utf8_lossy(&cmd_output.stdout),
                String::from_utf8_lossy(&cmd_output.stderr)
            );
        }

        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|_| {
                panic!("Failed to create output directory for {}", parent.display())
            });
        }

        fs::write(&output_path, &cmd_output.stdout)
            .unwrap_or_else(|_| panic!("Failed to write to {}", output_path.display()));
    });
}

#[cfg(test)]
mod tests {
    use super::InputFiles;
    use std::path::PathBuf;

    #[test]
    fn remove_files_removes_only_matching_files_under_base() {
        let mut inputs = InputFiles {
            files: vec![
                PathBuf::from("src/main.py"),
                PathBuf::from("src/mod.rs"),
                PathBuf::from("other/main.py"),
            ],
        };

        inputs.remove("src", "*.py");

        assert_eq!(
            inputs.files,
            vec![PathBuf::from("src/mod.rs"), PathBuf::from("other/main.py"),]
        );
    }
}
