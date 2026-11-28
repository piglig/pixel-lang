//! PixelLang language frontend: lexer, parser, name resolution and type checking.
//!
//! ```text
//! let files = BTreeMap::from([("main.pxl".to_string(), source)]);
//! let checked = pxl::check(&files);
//! for d in &checked.diagnostics { eprintln!("{}", checked.sources.render(d)); }
//! ```

pub mod ast;
pub mod check;
pub mod lexer;
pub mod parser;
pub mod span;
pub mod types;

use std::collections::{BTreeMap, HashMap};

use check::{Checker, Global, ModuleInfo};
use span::{Diagnostic, FileId, SourceMap, Span};
use types::ModId;

/// Bundled standard library modules, importable as `std/<name>.pxl`.
pub const STD: [(&str, &str); 2] = [
    ("std/collections.pxl", include_str!("std/collections.pxl")),
    ("std/view.pxl", include_str!("std/view.pxl")),
];

/// Result of checking a project.
pub struct Checked {
    pub sources: SourceMap,
    pub diagnostics: Vec<Diagnostic>,
    /// Present when every file parsed; type errors may still be in `diagnostics`.
    pub checker: Option<Checker>,
}

impl Checked {
    pub fn ok(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// Every diagnostic, rendered with file, line and source excerpt.
    pub fn report(&self) -> String {
        self.diagnostics
            .iter()
            .map(|d| self.sources.render(d))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Checks the cartridge contract: the entry module defines `flow` with no parameters,
    /// and `view`, if given, is a view of that flow in the same module.
    pub fn check_entry(&self, entry: &str, flow: &str, view: Option<&str>) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let Some(ck) = &self.checker else { return out };
        let Some(m) = ck.modules.iter().position(|m| m.path == entry) else {
            return out;
        };
        let file = self.sources.find(entry).unwrap_or(FileId(0));
        let at = Span::new(file, 0, 0);
        let scope = &ck.modules[m].scope;
        let flow_id = match scope.get(flow) {
            Some(Global::Flow(f)) => {
                let info = &ck.decls.flows[*f as usize];
                if !info.params.is_empty() {
                    out.push(Diagnostic::new(
                        "entry.flow",
                        info.span,
                        format!("the cartridge flow {flow} must take no parameters"),
                    ));
                }
                Some(*f)
            }
            _ => {
                out.push(Diagnostic::new(
                    "entry.flow",
                    at,
                    format!("{entry} has no flow named {flow}"),
                ));
                None
            }
        };
        if let Some(view) = view {
            match scope.get(view) {
                Some(Global::View(v)) => {
                    let info = &ck.decls.views[*v as usize];
                    if flow_id.is_some() && info.flow.is_some() && info.flow != flow_id {
                        out.push(Diagnostic::new(
                            "entry.view",
                            info.span,
                            format!("view {view} draws a different flow than {flow}"),
                        ));
                    }
                }
                _ => out.push(Diagnostic::new(
                    "entry.view",
                    at,
                    format!("{entry} has no view named {view}"),
                )),
            }
        }
        out
    }
}

/// Checks every `.pxl` file of a project, plus the standard library modules they import.
///
/// Runs on its own thread with a large stack: nesting is bounded by
/// [`parser::MAX_DEPTH`], and the checker recurses a few frames per level.
pub fn check(files: &BTreeMap<String, String>) -> Checked {
    // WebAssembly has no threads; its stack size is set at link time instead.
    if cfg!(target_arch = "wasm32") {
        return check_on_this_thread(files);
    }
    let files = files.clone();
    std::thread::Builder::new()
        .name("pxl-check".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || check_on_this_thread(&files))
        .expect("spawn checker thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn check_on_this_thread(files: &BTreeMap<String, String>) -> Checked {
    let mut sources = SourceMap::default();
    let mut diagnostics = Vec::new();
    let mut next_id = 0u32;
    let mut parsed: Vec<(String, ast::Module)> = Vec::new();
    let mut index: HashMap<String, ModId> = HashMap::new();
    let mut queue: Vec<String> = files
        .keys()
        .filter(|p| p.ends_with(".pxl"))
        .cloned()
        .collect();
    queue.reverse();
    let mut failed = false;
    let mut pending_imports: Vec<(ModId, ast::Import, String)> = Vec::new();

    while let Some(path) = queue.pop() {
        if index.contains_key(&path) {
            continue;
        }
        let text = match files.get(&path) {
            Some(t) => t.clone(),
            None => STD
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, t)| t.to_string())
                .unwrap_or_default(),
        };
        let file = sources.add(&path, &text);
        let module =
            lexer::lex(file, &text).and_then(|toks| parser::parse_module(&toks, &mut next_id));
        let module = match module {
            Ok(m) => m,
            Err(d) => {
                diagnostics.push(d);
                failed = true;
                ast::Module {
                    imports: vec![],
                    items: vec![],
                }
            }
        };
        let id = parsed.len() as ModId;
        index.insert(path.clone(), id);
        for imp in &module.imports {
            match resolve_import(&path, &imp.path, files) {
                Ok(target) => {
                    queue.push(target.clone());
                    pending_imports.push((id, imp.clone(), target));
                }
                Err(msg) => {
                    diagnostics.push(Diagnostic::new("import.path", imp.span, msg));
                    failed = true;
                }
            }
        }
        parsed.push((path, module));
    }
    if failed {
        return Checked {
            sources,
            diagnostics,
            checker: None,
        };
    }

    let mut modules: Vec<ModuleInfo> = parsed
        .into_iter()
        .map(|(path, ast)| ModuleInfo {
            path,
            ast,
            scope: HashMap::new(),
            imports: HashMap::new(),
        })
        .collect();
    for (from, imp, target) in pending_imports {
        let target_id = index[&target];
        let m = &mut modules[from as usize];
        if target_id == from {
            diagnostics.push(Diagnostic::new(
                "import.self",
                imp.span,
                "a module cannot import itself",
            ));
        } else if m
            .imports
            .insert(imp.alias.text.clone(), target_id)
            .is_some()
        {
            diagnostics.push(Diagnostic::new(
                "import.alias",
                imp.alias.span,
                format!("alias {} is used twice", imp.alias.text),
            ));
        }
    }
    let mut ck = Checker::new(modules);
    ck.run();
    diagnostics.append(&mut ck.diags);
    diagnostics.sort_by_key(|d| (d.span.file, d.span.start));
    diagnostics.dedup();
    Checked {
        sources,
        diagnostics,
        checker: Some(ck),
    }
}

/// Resolves an import relative to the importing file; `std/...` names the bundled library.
fn resolve_import(
    from: &str,
    import: &str,
    files: &BTreeMap<String, String>,
) -> Result<String, String> {
    if !import.ends_with(".pxl") {
        return Err(format!("import paths end in .pxl: {import:?}"));
    }
    if import.starts_with("std/") {
        return match STD.iter().find(|(p, _)| *p == import) {
            Some(_) => Ok(import.to_string()),
            None => Err(format!(
                "no standard module {import}; available: {}",
                STD.map(|(p, _)| p).join(", ")
            )),
        };
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for seg in import.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("{import} points outside the project"));
                }
            }
            s => parts.push(s),
        }
    }
    let path = parts.join("/");
    if files.contains_key(&path) {
        Ok(path)
    } else {
        Err(format!("cannot find {path}"))
    }
}
