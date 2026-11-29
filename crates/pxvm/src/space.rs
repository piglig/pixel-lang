//! Spatial snapshots: entities with positions and payloads, and directed links between them.
//! Every update returns a new snapshot; unshared snapshots are updated in place.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::value::{EntityVal, LinkVal, Value, P3};

const MAX_KEY_CHARS: usize = 256;

/// Below this many entities a plain scan beats building an index.
const INDEX_FROM: usize = 64;

#[derive(Debug, Default)]
pub struct Space {
    pub entities: IndexMap<Rc<str>, (P3, Value)>,
    pub links: IndexMap<Rc<str>, Link>,
    /// A grid over entity positions, built by the first neighbour query of a snapshot and
    /// dropped whenever a position changes.
    index: RefCell<Option<Grid>>,
    /// The `entities()` array of this snapshot, built on first use and dropped whenever an
    /// entity changes, so repeated calls in one tick share one array.
    listing: RefCell<Option<Rc<Vec<Value>>>>,
}

impl Clone for Space {
    fn clone(&self) -> Space {
        // Clones are made to be changed; let them build their own index.
        Space {
            entities: self.entities.clone(),
            links: self.links.clone(),
            index: RefCell::new(None),
            listing: RefCell::new(None),
        }
    }
}

#[derive(Debug)]
struct Grid {
    cell: f64,
    cells: HashMap<(i64, i64, i64), Vec<u32>>,
    /// The lowest and highest occupied cell on each axis; a flat world searches 9 cells.
    lo: (i64, i64, i64),
    hi: (i64, i64, i64),
}

fn cell_of(p: &P3, cell: f64) -> (i64, i64, i64) {
    // Float-to-int casts saturate, so far-away points share edge cells; distances are
    // always checked exactly afterwards.
    (
        (p.x / cell).floor() as i64,
        (p.y / cell).floor() as i64,
        (p.z / cell).floor() as i64,
    )
}

#[derive(Debug, Clone)]
pub struct Link {
    pub source: Rc<str>,
    pub target: Rc<str>,
    pub payload: Value,
}

type R<T> = Result<T, String>;

fn check_key(key: &str) -> R<()> {
    let n = key.chars().count();
    if n == 0 || n > MAX_KEY_CHARS {
        return Err(format!("keys must be 1-{MAX_KEY_CHARS} characters"));
    }
    Ok(())
}

impl Space {
    fn entity(&self, id: &str) -> R<&(P3, Value)> {
        self.entities
            .get(id)
            .ok_or_else(|| format!("no entity {id:?} in this snapshot"))
    }

    fn entity_mut(&mut self, id: &str) -> R<&mut (P3, Value)> {
        self.entities
            .get_mut(id)
            .ok_or_else(|| format!("no entity {id:?} in this snapshot"))
    }

    fn link_mut(&mut self, id: &str) -> R<&mut Link> {
        self.links
            .get_mut(id)
            .ok_or_else(|| format!("no link {id:?} in this snapshot"))
    }

    pub fn insert(&mut self, key: Rc<str>, at: P3, payload: Value) -> R<()> {
        self.index.get_mut().take();
        self.listing.get_mut().take();
        check_key(&key)?;
        if self.entities.contains_key(&key) {
            return Err(format!("entity {key:?} already exists"));
        }
        self.entities.insert(key, (at, payload));
        Ok(())
    }

    pub fn move_to(&mut self, id: &str, at: P3) -> R<()> {
        self.index.get_mut().take();
        self.listing.get_mut().take();
        self.entity_mut(id)?.0 = at;
        Ok(())
    }

    pub fn set_payload(&mut self, id: &str, payload: Value) -> R<()> {
        self.listing.get_mut().take();
        self.entity_mut(id)?.1 = payload;
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> R<()> {
        self.entity(id)?;
        if self
            .links
            .values()
            .any(|l| &*l.source == id || &*l.target == id)
        {
            return Err(format!(
                "entity {id:?} still has links; disconnect them first"
            ));
        }
        self.listing.get_mut().take();
        self.index.get_mut().take();
        self.entities.shift_remove(id);
        Ok(())
    }

    pub fn connect(
        &mut self,
        key: Rc<str>,
        source: Rc<str>,
        target: Rc<str>,
        payload: Value,
    ) -> R<()> {
        check_key(&key)?;
        self.entity(&source)?;
        self.entity(&target)?;
        if self.links.contains_key(&key) {
            return Err(format!("link {key:?} already exists"));
        }
        self.links.insert(
            key,
            Link {
                source,
                target,
                payload,
            },
        );
        Ok(())
    }

    pub fn disconnect(&mut self, id: &str) -> R<()> {
        self.link_mut(id)?;
        self.links.shift_remove(id);
        Ok(())
    }

    pub fn set_link_payload(&mut self, id: &str, payload: Value) -> R<()> {
        self.link_mut(id)?.payload = payload;
        Ok(())
    }

    pub fn entity_value(&self, id: &str) -> Option<Value> {
        let (key, (position, payload)) = self.entities.get_key_value(id)?;
        Some(Value::Entity(Rc::new(EntityVal {
            id: key.clone(),
            position: *position,
            payload: payload.clone(),
        })))
    }

    /// The entity at a position in insertion order, as a value.
    fn value_at(&self, i: usize) -> Value {
        let (key, (position, payload)) = self.entities.get_index(i).expect("index in range");
        Value::Entity(Rc::new(EntityVal {
            id: key.clone(),
            position: *position,
            payload: payload.clone(),
        }))
    }

    pub fn link_value(&self, id: &str) -> Option<Value> {
        let (key, l) = self.links.get_key_value(id)?;
        Some(Value::Link(Rc::new(LinkVal {
            id: key.clone(),
            source: l.source.clone(),
            target: l.target.clone(),
            payload: l.payload.clone(),
        })))
    }

    pub fn entities_array(&self) -> Rc<Vec<Value>> {
        self.listing
            .borrow_mut()
            .get_or_insert_with(|| {
                Rc::new(
                    self.entities
                        .iter()
                        .map(|(key, (position, payload))| {
                            Value::Entity(Rc::new(EntityVal {
                                id: key.clone(),
                                position: *position,
                                payload: payload.clone(),
                            }))
                        })
                        .collect(),
                )
            })
            .clone()
    }

    pub fn links_where(&self, keep: impl Fn(&Link) -> bool) -> Vec<Value> {
        self.links
            .iter()
            .filter(|(_, l)| keep(l))
            .filter_map(|(k, _)| self.link_value(k))
            .collect()
    }

    /// Other entities within `radius` of `id`, boundary included, in insertion order.
    pub fn neighbors(&self, id: &str, radius: f64) -> R<Vec<Value>> {
        if !radius.is_finite() || radius < 0.0 {
            return Err("radius must be finite and not negative".into());
        }
        let (me, _, &(origin, _)) = self
            .entities
            .get_full(id)
            .ok_or_else(|| format!("no entity {id:?} in this snapshot"))?;
        let r2 = radius * radius;
        if self.entities.len() < INDEX_FROM || radius == 0.0 {
            return Ok(self
                .entities
                .iter()
                .enumerate()
                .filter(|(i, (_, (p, _)))| *i != me && dist2(&origin, p) <= r2)
                .map(|(i, _)| self.value_at(i))
                .collect());
        }
        // Cells a little wider than the radius: every neighbour is then in the 27 cells
        // around the origin, with room to spare for rounding.
        let wanted = radius * 1.0001;
        let mut index = self.index.borrow_mut();
        if !index
            .as_ref()
            .is_some_and(|g| g.cell >= wanted && g.cell <= wanted * 4.0)
        {
            let mut cells: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
            let (mut lo, mut hi) = (
                (i64::MAX, i64::MAX, i64::MAX),
                (i64::MIN, i64::MIN, i64::MIN),
            );
            for (i, (_, (p, _))) in self.entities.iter().enumerate() {
                let c = cell_of(p, wanted);
                lo = (lo.0.min(c.0), lo.1.min(c.1), lo.2.min(c.2));
                hi = (hi.0.max(c.0), hi.1.max(c.1), hi.2.max(c.2));
                cells.entry(c).or_default().push(i as u32);
            }
            *index = Some(Grid {
                cell: wanted,
                cells,
                lo,
                hi,
            });
        }
        let grid = index.as_ref().expect("built above");
        let (cx, cy, cz) = cell_of(&origin, grid.cell);
        // The origin is in the grid, so each range holds at least its own cell.
        let span =
            |c: i64, lo: i64, hi: i64| c.saturating_sub(1).max(lo)..=c.saturating_add(1).min(hi);
        let mut hits: Vec<u32> = Vec::new();
        for x in span(cx, grid.lo.0, grid.hi.0) {
            for y in span(cy, grid.lo.1, grid.hi.1) {
                for z in span(cz, grid.lo.2, grid.hi.2) {
                    if let Some(list) = grid.cells.get(&(x, y, z)) {
                        hits.extend(list.iter().filter(|&&i| {
                            i as usize != me && dist2(&origin, &self.entities[i as usize].0) <= r2
                        }));
                    }
                }
            }
        }
        // Saturated edge cells can repeat; insertion order is the contract.
        hits.sort_unstable();
        hits.dedup();
        Ok(hits
            .into_iter()
            .map(|i| self.value_at(i as usize))
            .collect())
    }
}

pub fn dist2(a: &P3, b: &P3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}
