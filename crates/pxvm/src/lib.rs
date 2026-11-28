//! PixelLang bytecode compiler and deterministic virtual machine.
//!
//! ```text
//! let program = Rc::new(pxvm::build(&files)?);
//! let mut world = pxvm::World::new(program, "main.pxl", "Pond", seed, inputs)?;
//! let output = world.step_idle()?;
//! let scene = world.view("main.pxl", "PondView")?;
//! ```

mod builtins;
pub mod compile;
pub mod literal;
pub mod program;
pub mod space;
pub mod value;
pub mod vm;
pub mod world;

use std::collections::BTreeMap;

pub use program::Program;
pub use value::Value;
pub use vm::Fault;
pub use world::{Snapshot, World};

/// Checks and compiles a project. On failure returns rendered diagnostics.
pub fn build(files: &BTreeMap<String, String>) -> Result<Program, String> {
    let checked = pxl::check(files);
    if !checked.ok() {
        return Err(checked.report());
    }
    compile::compile(&checked)
}
