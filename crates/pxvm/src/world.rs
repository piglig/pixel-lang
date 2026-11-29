//! The host side: one running world, stepped one tick at a time.

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;

use crate::program::Program;
use crate::value::Value;
use crate::vm::{self, Env, Fault};

/// Instructions one step or one view call may execute.
pub const DEFAULT_BUDGET: u64 = 200_000_000;

#[derive(Clone)]
pub struct Snapshot {
    state: Value,
    last_output: Option<Value>,
    tick: i64,
}

impl Snapshot {
    pub fn tick(&self) -> i64 {
        self.tick
    }
}

pub struct World {
    program: Rc<Program>,
    flow: u32,
    state: Value,
    last_output: Option<Value>,
    tick: i64,
    /// The cartridge seed. Each tick draws from its own stream, derived from the seed and the
    /// tick, so an event that draws extra numbers changes nothing in later ticks' draws.
    seed: u64,
    inputs: BTreeMap<String, String>,
    log: Vec<String>,
    pub budget: u64,
}

impl World {
    /// Starts `flow` from `module`. Its state initializers run now, at tick 0.
    pub fn new(
        program: Rc<Program>,
        module: &str,
        flow: &str,
        seed: u64,
        inputs: BTreeMap<String, String>,
    ) -> Result<World, Fault> {
        let f = program
            .flow(module, flow)
            .ok_or_else(|| Fault::new(format!("{module} has no flow {flow}")))?;
        let meta = &program.flows[f as usize];
        let mut world = World {
            program: program.clone(),
            flow: f,
            state: Value::Unit,
            last_output: None,
            tick: 0,
            seed,
            inputs,
            log: Vec::new(),
            budget: DEFAULT_BUDGET,
        };
        world.state = world.run(meta.init, vec![], Some(stream(seed, -1)))?;
        Ok(world)
    }

    /// Runs a function; with a `random` stream it may draw random numbers, without one it may not.
    fn run(&mut self, func: u32, args: Vec<Value>, random: Option<u64>) -> Result<Value, Fault> {
        let program = self.program.clone();
        let mut random = random;
        let mut env = Env {
            random: random.as_mut(),
            tick: self.tick,
            inputs: &self.inputs,
            log: &mut self.log,
        };
        let budget = self.budget;
        match catch_unwind(AssertUnwindSafe(|| {
            vm::call(&program, func, args, &mut env, budget)
        })) {
            Ok(r) => r,
            Err(_) => Err(Fault::new("internal error in the virtual machine")),
        }
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn tick(&self) -> i64 {
        self.tick
    }

    pub fn state(&self) -> &Value {
        &self.state
    }

    pub fn last_output(&self) -> Option<&Value> {
        self.last_output.as_ref()
    }

    /// Everything needed to come back to this tick later: cheap, as values are shared.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            state: self.state.clone(),
            last_output: self.last_output.clone(),
            tick: self.tick,
        }
    }

    /// Returns to a snapshot of this world. Stepping from there replays exactly.
    pub fn restore(&mut self, s: &Snapshot) {
        self.state = s.state.clone();
        self.last_output = s.last_output.clone();
        self.tick = s.tick;
        self.log.clear();
    }

    /// Log lines written so far, removed from the world.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// Advances one tick with the given step arguments. On a fault the world is unchanged.
    pub fn step(&mut self, args: Vec<Value>) -> Result<Value, Fault> {
        let meta = self.program.flows[self.flow as usize].clone();
        if args.len() != meta.step_params.len() {
            return Err(Fault::new(format!(
                "{} step takes {} argument(s), got {}",
                meta.name,
                meta.step_params.len(),
                args.len()
            )));
        }
        let mut call_args = vec![self.state.clone()];
        call_args.extend(args);
        call_args.push(Value::Int(self.tick));
        let log_len = self.log.len();
        let result = self.run(meta.step, call_args, Some(stream(self.seed, self.tick)));
        let (state, output) = match result {
            Ok(Value::Tuple(t)) if t.len() == 2 => (t[0].clone(), t[1].clone()),
            Ok(_) => return Err(Fault::new("internal: step returned no state")),
            Err(f) => {
                self.log.truncate(log_len);
                return Err(f);
            }
        };
        self.state = state;
        self.last_output = Some(output.clone());
        self.tick += 1;
        Ok(output)
    }

    /// Steps with no input: every step parameter must be an Option, and gets None.
    pub fn step_idle(&mut self) -> Result<Value, Fault> {
        let meta = &self.program.flows[self.flow as usize];
        if let Some((name, _)) = meta.step_params.iter().find(|(_, optional)| !optional) {
            return Err(Fault::new(format!(
                "step parameter {name} needs a value; only Option parameters can be left empty"
            )));
        }
        let args = vec![Value::none(); meta.step_params.len()];
        self.step(args)
    }

    /// Calls a view of this world's flow on the current state.
    pub fn view(&mut self, module: &str, name: &str) -> Result<Value, Fault> {
        let v = self
            .program
            .view(module, name)
            .ok_or_else(|| Fault::new(format!("{module} has no view {name}")))?;
        let meta = self.program.views[v as usize].clone();
        if meta.flow != self.flow {
            return Err(Fault::new(format!("view {name} draws a different flow")));
        }
        let mut args = vec![self.state.clone()];
        if meta.takes_output {
            match &self.last_output {
                Some(o) => args.push(o.clone()),
                None => {
                    return Err(Fault::new(format!(
                        "view {name} needs the output of a step; step the world first"
                    )))
                }
            }
        }
        let log_len = self.log.len();
        let r = self.run(meta.func, args, None);
        // Views draw; they never add to the record.
        self.log.truncate(log_len);
        r
    }
}

/// The start of the random stream for one tick (`-1` is the state initializers).
fn stream(seed: u64, tick: i64) -> u64 {
    let mut s = seed ^ (tick as u64).wrapping_mul(0xD1B5_4A32_D192_ED03);
    crate::builtins::rng_next(&mut s)
}
