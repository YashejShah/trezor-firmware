use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use crate::helpers::{join_paths_lexically, make_output_path, make_path_relative_to_manifest};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildAttrs {
    pub flags: Vec<String>,
    pub defines: Vec<(String, Option<String>)>,
    pub includes: Vec<PathBuf>,
}

impl BuildAttrs {
    pub fn merge(&mut self, other: &BuildAttrs) {
        for flag in &other.flags {
            if !self.flags.contains(flag) {
                self.flags.push(flag.clone());
            }
        }

        for define in &other.defines {
            if !self.defines.contains(define) {
                self.defines.push(define.clone());
            }
        }

        for include in &other.includes {
            if !self.includes.contains(include) {
                self.includes.push(include.clone());
            }
        }
    }

    pub fn add_flag(&mut self, flag: &str) {
        if !self.flags.contains(&flag.to_string()) {
            self.flags.push(flag.to_string());
        }
    }

    pub fn add_define(&mut self, name: &str, value: Option<&str>) {
        let pair = (name.to_string(), value.map(|v| v.to_string()));
        if !self.defines.contains(&pair) {
            self.defines.push(pair);
        }
    }

    pub fn add_include(&mut self, path: impl AsRef<Path>) {
        let path = make_path_relative_to_manifest(path);
        if !self.includes.contains(&path) {
            self.includes.push(path);
        }
    }
}

#[derive(Clone)]
struct SourceEntry {
    src: PathBuf,
    attrs: Option<BuildAttrs>,
}

#[derive(Default, Clone)]
pub struct CLibrary {
    sources: Vec<SourceEntry>,

    private: BuildAttrs,
    public: BuildAttrs,

    libs: Vec<String>,
}

fn emit_deps(content: &str) {
    for line in content.lines() {
        // Clean up the .d format (target: dependency1 dependency2 ...)
        let parts = line.split(':').next_back().unwrap_or("");
        for path in parts.split_whitespace() {
            if path != "\\" {
                println!("cargo:rerun-if-changed={}", path);
            }
        }
    }
}

#[derive(Clone)]
struct CompileUnit {
    index: usize,
    input: PathBuf,
    output: PathBuf,
    dep: PathBuf,
    source_attrs: Option<BuildAttrs>,
}

fn determine_parallel_jobs(unit_count: usize) -> usize {
    env::var("CBUILD_JOBS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .or_else(|| {
            env::var("NUM_JOBS")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|v| *v > 0)
        })
        .unwrap_or_else(|| {
            thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
        })
        .max(1)
        .min(unit_count.max(1))
}

impl CLibrary {
    fn append_build_attrs_to_cmd(cmd: &mut std::process::Command, attrs: &BuildAttrs) {
        for flag in &attrs.flags {
            cmd.arg(flag);
        }

        for dir in &attrs.includes {
            cmd.arg("-I").arg(dir);
        }

        for (name, value) in &attrs.defines {
            match value {
                Some(value) => {
                    cmd.arg(format!("-D{}={}", name, value));
                }
                None => {
                    cmd.arg(format!("-D{}", name));
                }
            }
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a single source file to the library.
    ///
    /// The path should be relative to the crate root or absolute.
    pub fn add_source(&mut self, src: impl AsRef<Path>) {
        self.add_source_with_attrs(src, None);
    }

    /// Adds a single source file with per-source build attributes.
    ///
    /// The path should be relative to the crate root or absolute.
    pub fn add_source_with_attrs(&mut self, src: impl AsRef<Path>, attrs: Option<BuildAttrs>) {
        let src = make_path_relative_to_manifest(src);
        self.sources.push(SourceEntry {
            src,
            attrs: attrs.clone(),
        });
    }

    pub fn get_sources(&self) -> Vec<&PathBuf> {
        self.sources.iter().map(|entry| &entry.src).collect()
    }

    /// Adds multiple source files to the library.
    ///
    /// The paths should be relative to the crate root or absolute.
    pub fn add_sources<I, P>(&mut self, sources: I)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        self.add_sources_with_attrs(sources, None);
    }

    /// Adds multiple source files with the same build attributes.
    ///
    /// Each source path should be relative to the crate root or absolute.
    pub fn add_sources_with_attrs<I, P>(&mut self, sources: I, attrs: Option<BuildAttrs>)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for src in sources {
            self.add_source_with_attrs(src, attrs.clone());
        }
    }

    pub fn add_sources_from_folder<I, P>(&mut self, prefix: impl AsRef<Path>, sources: I)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        self.add_sources_from_folder_with_attrs(prefix, sources, None);
    }

    pub fn add_sources_from_folder_with_attrs<I, P>(
        &mut self,
        prefix: impl AsRef<Path>,
        sources: I,
        attrs: Option<BuildAttrs>,
    ) where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for src in sources {
            let full_path = prefix.as_ref().join(src.as_ref());
            self.add_source_with_attrs(full_path, attrs.clone());
        }
    }

    /// Adds include directory to the library.
    ///
    /// The path should be relative to the crate root or absolute.
    pub fn add_include(&mut self, path: impl AsRef<Path>) {
        self.private.add_include(path);
    }

    /// Adds multiple include directories to the library.
    ///
    /// The paths should be relative to the crate root or absolute.
    pub fn add_includes<I, P>(&mut self, paths: I)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for path in paths {
            self.add_include(path);
        }
    }

    /// Adds a preprocessor define to the library.
    ///
    /// `value` is optional and can be used for defines like `-DNAME=value`.
    /// If `value` is `None`, it will be treated as `-DNAME`.
    pub fn add_define(&mut self, name: &str, value: Option<&str>) {
        let pair = (name.to_string(), value.map(|v| v.to_string()));
        if !self.private.defines.contains(&pair) {
            self.private.defines.push(pair);
        }
    }

    /// Adds multiple preprocessor defines to the library.
    ///
    pub fn add_defines<I, N, V>(&mut self, defines: I)
    where
        I: IntoIterator<Item = (N, Option<V>)>,
        N: AsRef<str>,
        V: AsRef<str>,
    {
        for (name, value) in defines {
            self.add_define(name.as_ref(), value.as_ref().map(|v| v.as_ref()));
        }
    }

    pub fn add_public_include(&mut self, path: impl AsRef<Path>) {
        self.public.add_include(path);
    }

    pub fn add_public_includes<I, P>(&mut self, paths: I)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for path in paths {
            self.add_public_include(path);
        }
    }

    pub fn add_public_define(&mut self, name: &str, value: Option<&str>) {
        self.public.add_define(name, value);
    }

    pub fn add_public_defines<I, N, V>(&mut self, defines: I)
    where
        I: IntoIterator<Item = (N, Option<V>)>,
        N: AsRef<str>,
        V: AsRef<str>,
    {
        for (name, value) in defines {
            self.add_public_define(name.as_ref(), value.as_ref().map(|v| v.as_ref()));
        }
    }

    pub fn add_flag(&mut self, flag: &str) {
        self.private.add_flag(flag);
    }

    pub fn add_flags(&mut self, flags: &[&str]) {
        for flag in flags {
            self.add_flag(flag);
        }
    }

    pub fn add_public_flag(&mut self, flag: &str) {
        self.public.add_flag(flag);
    }

    pub fn add_public_flags<I, F>(&mut self, flags: I)
    where
        I: IntoIterator<Item = F>,
        F: AsRef<str>,
    {
        for flag in flags {
            self.add_public_flag(flag.as_ref());
        }
    }

    fn add_lib(&mut self, lib: &str) {
        let lib = lib.to_string();
        if !self.libs.contains(&lib) {
            self.libs.push(lib);
        }
    }

    /// Use another C library defined in a different crate.
    ///
    /// This will automatically import the public include paths, defines,
    /// and flags from that crate.
    pub fn use_lib(&mut self, crate_name: &str) {
        self.add_lib(crate_name);

        let get_c_public = |crate_name: &str, kind: &str| -> String {
            std::env::var(format!(
                "DEP_{}_PUBLIC_C_{}",
                crate_name.to_uppercase(),
                kind
            ))
            .unwrap_or_default()
        };

        let public_inc = get_c_public(crate_name, "INCLUDES");

        for dir in public_inc.split(';').filter(|path| !path.is_empty()) {
            self.add_public_include(dir);
        }

        let public_defines = get_c_public(crate_name, "DEFINES");

        for def in public_defines.split(';').filter(|def| !def.is_empty()) {
            let parts: Vec<&str> = def.splitn(2, '=').collect();
            let name = parts[0];
            let value = if parts.len() > 1 {
                Some(parts[1])
            } else {
                None
            };
            self.add_public_define(name, value);
        }

        let public_flags = get_c_public(crate_name, "FLAGS");

        for flag in public_flags.split(';').filter(|flag| !flag.is_empty()) {
            self.add_public_flag(flag);
        }

        let public_libs = get_c_public(crate_name, "LIBS");

        for lib in public_libs.split(';').filter(|lib| !lib.is_empty()) {
            self.add_lib(lib);
        }
    }

    fn export_public_link_libs(&self) {
        self.libs.iter().for_each(|lib| {
            println!("cargo:rustc-link-lib=static={lib}");
        });
    }

    fn export_public_c_libs_metadata(&self, lib: &str) {
        let mut exported_public_libs = self.libs.clone();
        let lib = lib.to_string();
        if !exported_public_libs.contains(&lib) {
            exported_public_libs.push(lib);
        }
        println!(
            "cargo::metadata=public_c_libs={}",
            exported_public_libs
                .iter()
                .map(|lib| lib.to_string())
                .collect::<Vec<_>>()
                .join(";")
        );
    }

    fn export_public_c_includes_metadata(&self) {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let public_includes = self
            .public
            .includes
            .iter()
            .map(|dir| {
                if dir.is_absolute() {
                    dir.to_string_lossy().to_string()
                } else {
                    join_paths_lexically(&manifest_dir, dir)
                        .to_string_lossy()
                        .to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(";");
        println!("cargo::metadata=public_c_includes={}", public_includes);
    }

    fn export_public_c_defines_metadata(&self) {
        let public_defines = self
            .public
            .defines
            .iter()
            .map(|(name, value)| {
                if let Some(val) = value {
                    format!("{}={}", name, val)
                } else {
                    name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(";");
        println!("cargo::metadata=public_c_defines={}", public_defines);
    }

    fn export_public_c_flags_metadata(&self) {
        let public_flags = self.public.flags.join(";");
        println!("cargo::metadata=public_c_flags={}", public_flags);
    }

    fn export_c_compiler_includes_metadata(&self) {
        let compiler = cc::Build::new().get_compiler();
        let compile_result = compiler
            .to_command()
            .arg("-E")
            .arg("-Wp,-v")
            .arg("-")
            .output()
            .expect("compiler failed to execute");
        if !compile_result.status.success() {
            panic!("compiler failed");
        }

        let compiler_output =
            String::from_utf8(compile_result.stderr).expect("compiler returned invalid output");

        let compiler_includes = compiler_output
            .lines()
            .skip_while(|s| !s.contains("search starts here:"))
            .take_while(|s| !s.contains("End of search list."))
            .filter(|s| s.starts_with(' '))
            .map(|s| s.trim().to_string())
            .collect::<Vec<_>>()
            .join(";");

        println!("cargo::metadata=c_compiler_includes={}", compiler_includes);
    }

    fn export_build_metadata(&self, lib_name: &str) {
        self.export_public_link_libs();
        self.export_public_c_libs_metadata(lib_name);
        self.export_public_c_includes_metadata();
        self.export_public_c_defines_metadata();
        self.export_public_c_flags_metadata();
        // Export compiler default include paths (for bindgen)
        //TODO!@# maybe do not export in emulator build
        self.export_c_compiler_includes_metadata();
    }

    pub fn build(self: &CLibrary) {
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let base_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
        let mut compile_units = Vec::new();

        for (index, source_entry) in self.sources.iter().enumerate() {
            let src = &source_entry.src;

            let input = join_paths_lexically(&base_dir, src);
            let output = make_output_path(&base_dir, src, &out_dir, "o");

            let dep = output.with_extension("d");

            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent).expect("Failed to create output directory");
            }

            compile_units.push(CompileUnit {
                index,
                input,
                output,
                dep,
                source_attrs: source_entry.attrs.clone(),
            });
        }

        let compile_config = Arc::new(self.clone());

        let jobs = determine_parallel_jobs(compile_units.len());

        let (work_tx, work_rx) = mpsc::channel::<CompileUnit>();
        let work_rx = Arc::new(Mutex::new(work_rx));
        let (result_tx, result_rx) =
            mpsc::channel::<Result<(usize, PathBuf, Option<String>), String>>();

        let tool = compile_config.create_configured_tool();

        let mut workers = Vec::with_capacity(jobs);
        for _ in 0..jobs {
            let work_rx = Arc::clone(&work_rx);
            let result_tx = result_tx.clone();
            let compile_config = Arc::clone(&compile_config);
            let tool = tool.clone();

            workers.push(thread::spawn(move || {
                loop {
                    let unit = {
                        let receiver = work_rx.lock().expect("Failed to lock work queue");
                        receiver.recv()
                    };

                    let Ok(unit) = unit else {
                        break;
                    };

                    let result = compile_config.compile_source_unit(&unit, &tool);

                    if result_tx.send(result).is_err() {
                        break;
                    }
                }
            }));
        }

        for unit in compile_units {
            work_tx
                .send(unit)
                .expect("Failed to submit compilation task");
        }
        drop(work_tx);
        drop(result_tx);

        let mut compiled = Vec::new();
        while let Ok(result) = result_rx.recv() {
            match result {
                Ok(entry) => compiled.push(entry),
                Err(err) => panic!("{}", err),
            }
        }

        for worker in workers {
            worker.join().expect("Failed to join compilation worker");
        }

        compiled.sort_by_key(|(index, _, _)| *index);

        let mut objects = Vec::with_capacity(compiled.len());
        for (_, obj_path, dep_content) in compiled {
            if let Some(content) = dep_content {
                emit_deps(&content);
            }
            objects.push(obj_path);
        }

        // Batch all objects into ONE static library
        let mut lib = cc::Build::new();
        for obj in objects {
            lib.object(obj);
        }

        let lib_name =
            env::var("CARGO_MANIFEST_LINKS").unwrap_or_else(|_| "native_part".to_string());

        lib.compile(&lib_name);

        self.export_build_metadata(&lib_name);
    }

    pub fn create_configured_tool(&self) -> cc::Tool {
        let mut build = cc::Build::new();
        build.warnings(false);

        for flag in &self.private.flags {
            build.flag(flag);
        }

        for flag in &self.public.flags {
            build.flag(flag);
        }

        for dir in &self.public.includes {
            build.include(dir);
        }

        for dir in &self.private.includes {
            build.include(dir);
        }

        for def in &self.public.defines {
            build.define(&def.0, def.1.as_deref());
        }

        for def in &self.private.defines {
            build.define(&def.0, def.1.as_deref());
        }

        build.get_compiler()
    }

    fn compile_source_unit(
        &self,
        unit: &CompileUnit,
        tool: &cc::Tool,
    ) -> Result<(usize, PathBuf, Option<String>), String> {
        let mut cmd = tool.to_command();

        if let Some(attrs) = &unit.source_attrs {
            Self::append_build_attrs_to_cmd(&mut cmd, attrs);
        }

        cmd.arg("-c")
            .arg("-MMD")
            .arg("-MF")
            .arg(&unit.dep)
            .arg("-o")
            .arg(&unit.output)
            .arg(&unit.input);

        let output = cmd.output().map_err(|err| {
            format!(
                "Failed to execute compiler for {}: {}",
                unit.input.display(),
                err
            )
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let details = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                "no compiler output".to_string()
            };

            return Err(format!(
                "Failed to compile {}: {}",
                unit.input.display(),
                details
            ));
        }

        let dep_content = fs::read_to_string(&unit.dep).ok();
        Ok((unit.index, unit.output.clone(), dep_content))
    }

    pub fn build_upydef(&self, extra_sources: &[PathBuf]) -> Vec<PathBuf> {
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let base_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());

        let mut generated_files = Vec::new();

        let sources = self
            .sources
            .iter()
            .map(|entry| (entry.src.clone(), entry.attrs.clone()))
            .chain(extra_sources.iter().cloned().map(|src| (src, None)))
            .collect::<Vec<_>>();

        let tool = self.create_configured_tool();

        for (src, source_attrs) in &sources {
            let input = join_paths_lexically(&base_dir, src);
            let output = make_output_path(&base_dir, src, &out_dir, "upydef");

            let mut cmd = tool.clone().to_command();

            if let Some(attrs) = source_attrs {
                Self::append_build_attrs_to_cmd(&mut cmd, attrs);
            }

            cmd.args(["-E", "-DNO_QSTR", "-DN_X64", "-DN_X86", "-DN_THUMB"])
                .arg(&input)
                .arg("-o")
                .arg(&output);

            let inputs = vec![&input];
            let outputs = vec![&output];
            crate::run_cmd(&mut cmd, &inputs, &outputs);

            generated_files.push(output);
        }

        generated_files
    }

    /// Preprocesses a C header/source file using the configured C compiler.
    ///
    /// This runs the compiler in preprocessor mode (`-E`) and writes output
    /// to `output`.
    pub fn preprocess_file(&self, input: &Path, output: &Path) {
        let mut cmd = self.create_configured_tool().to_command();
        cmd.arg("-E").arg(input).arg("-o").arg(output);
        crate::run_cmd(&mut cmd, &[input], &[output]);
    }
}
