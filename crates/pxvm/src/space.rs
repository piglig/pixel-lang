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
}

impl Clone for Space {
    fn clone(&self) -> Space {
        // Clones are made to be changed; let them build their own index.
        Space {
            entities: self.entities.clone(),
            links: self.links.clone(),
            index: RefCell::new(None),
        }
    }
}

#[derive(Debug)]
struct Grid {
    cell: f64,
    cells: HashMap<(i64, i64, i64), Vec<u32>>,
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
        check_key(&key)?;
        if self.entities.contains_key(&key) {
            return Err(format!("entity {key:?} already exists"));
        }
        self.entities.insert(key, (at, payload));
        Ok(())
    }

    pub fn move_to(&mut self, id: &str, at: P3) -> R<()> {
        self.index.get_mut().take();
        self.entity_mut(id)?.0 = at;
        Ok(())
    }

    pub fn set_payload(&mut self, id: &str, payload: Value) -> R<()> {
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

    pub fn link_value(&self, id: &str) -> Option<Value> {
        let (key, l) = self.links.get_key_value(id)?;
        Some(Value::Link(Rc::new(LinkVal {
            id: key.clone(),
            source: l.source.clone(),
            target: l.target.clone(),
            payload: l.payload.clone(),
        })))
    }

    pub fn entities_array(&self) -> Vec<Value> {
        self.entities
            .keys()
            .filter_map(|k| self.entity_value(k))
            .collect()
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
        let (origin, _) = *self.entity(id)?;
        let r2 = radius * radius;
        if self.entities.len() < INDEX_FROM || radius == 0.0 {
            return Ok(self
                .entities
                .iter()
                .filter(|(k, (p, _))| &***k != id && dist2(&origin, p) <= r2)
                .filter_map(|(k, _)| self.entity_value(k))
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
            for (i, (_, (p, _))) in self.entities.iter().enumerate() {
                cells.entry(cell_of(p, wanted)).or_default().push(i as u32);
            }
            *index = Some(Grid {
                cell: wanted,
                cells,
            });
        }
        let grid = index.as_ref().expect("built above");
        let (cx, cy, cz) = cell_of(&origin, grid.cell);
        let me = self.entities.get_index_of(id);
        let mut hits: Vec<u32> = Vec::new();
        for dx in -1..=1i64 {
            for dy in -1..=1i64 {
                for dz in -1..=1i64 {
                    let key = (
                        cx.saturating_add(dx),
                        cy.saturating_add(dy),
                        cz.saturating_add(dz),
                    );
                    if let Some(list) = grid.cells.get(&key) {
                        hits.extend(list.iter().filter(|&&i| {
                            Some(i as usize) != me
                                && dist2(&origin, &self.entities[i as usize].0) <= r2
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
            .filter_map(|i| {
                self.entities
                    .get_index(i as usize)
                    .and_then(|(k, _)| self.entity_value(k))
            })
            .collect())
    }
}

pub fn dist2(a: &P3, b: &P3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}
