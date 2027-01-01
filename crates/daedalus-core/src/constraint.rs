//! Sketches held in shape by constraints and dimensions (milestone 9): points, lines, circles and arcs on a workplane, kept
//! by geometric constraints (coincident, horizontal, vertical, parallel, perpendicular, equal, tangent, on a line or a
//! circle, fixed) and driving dimensions (distance, length, radius, angle). A dimension's value may be a formula of the
//! sketch's named parameters (`width/2`), worked out by the Dynamic Components' evaluator ([`crate::dynamic::number`]).
//!
//! Every edit (a constraint added, a dimension or a parameter changed, a point dragged) solves the sketch again, part by
//! part: the constraints split it into parts that share no unknowns, and a part whose constraints all still hold is left
//! alone. Each step is the smallest movement that mends what no longer holds (damped least squares, see `solve.rs`), so the
//! edited value is held and what the constraints leave free stays where it was. An edit that cannot be solved leaves the
//! sketch as it was and names the constraints that pull against each other; [`Sketch::report`] tells how much is still
//! free and which constraints the others already imply.

use crate::dynamic;
use crate::sketch::{Plane, DEFAULT_ARC_SEGMENTS, DEFAULT_CIRCLE_SEGMENTS};
use crate::Mesh;
use std::collections::HashMap;

mod solve;

/// A point of a sketch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PointId(usize);

/// A line of a sketch, between two of its points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LineId(usize);

/// A circle of a sketch, or an arc of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CircleId(usize);

/// A constraint of a sketch. Numbers are never given out twice in one sketch, even for a constraint that was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConstraintId(u32);

/// A point a constraint names: a point of the sketch, or an end of an arc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pt {
    Point(PointId),
    /// Where an arc starts (at its start angle).
    Start(CircleId),
    /// Where an arc ends.
    End(CircleId),
}

impl From<PointId> for Pt {
    fn from(p: PointId) -> Pt {
        Pt::Point(p)
    }
}

/// What keeps a sketch in shape. Directions are the plane's: horizontal is along its `u` axis.
///
/// The dimensions (`Distance`, `DistanceToLine`, `Length`, `Radius`, `Angle`) drive the sketch; their value is text: a
/// length in any unit (`4`, `300mm`, metres when none is written), an angle in degrees, or a formula of the sketch's
/// parameters, with or without its `=` (`width/2`).
#[derive(Debug, Clone, PartialEq)]
pub enum Constraint {
    /// The two points are one.
    Coincident(Pt, Pt),
    Horizontal(LineId),
    Vertical(LineId),
    Parallel(LineId, LineId),
    Perpendicular(LineId, LineId),
    /// The two lines are as long as each other.
    EqualLength(LineId, LineId),
    /// The two circles or arcs have one radius.
    EqualRadius(CircleId, CircleId),
    /// The line touches the circle or arc: at a point the other constraints put on both (the line's end joined to an end of
    /// the arc, or a point put on the line and on the circle), otherwise anywhere along it, the centre staying on the side
    /// of the line it is on.
    Tangent(LineId, CircleId),
    /// The two circles or arcs touch: at a point that is on both (two arcs' joined ends), otherwise anywhere, from outside or
    /// from inside, whichever they are nearer to.
    TangentCircles(CircleId, CircleId),
    /// The point lies on the line, or on where it would run on past its ends.
    PointOnLine(Pt, LineId),
    /// The point lies on the circle (on an arc's, past its ends too).
    PointOnCircle(Pt, CircleId),
    /// The point stays at this place, in the plane's coordinates.
    Fixed(Pt, [f64; 2]),
    /// The distance between two points.
    Distance(Pt, Pt, String),
    /// The distance of a point from a line, on the side it is on.
    DistanceToLine(Pt, LineId, String),
    Length(LineId, String),
    Radius(CircleId, String),
    /// The angle the first line turns through, counter-clockwise about the plane's normal, to lie along the second (lines,
    /// so a half turn more is the same).
    Angle(LineId, LineId, String),
}

impl Constraint {
    /// A dimension's value as typed; None for a geometric constraint.
    pub fn dimension(&self) -> Option<&str> {
        match self {
            Constraint::Distance(.., v)
            | Constraint::DistanceToLine(.., v)
            | Constraint::Length(_, v)
            | Constraint::Radius(_, v)
            | Constraint::Angle(.., v) => Some(v),
            _ => None,
        }
    }

    fn dimension_mut(&mut self) -> Option<&mut String> {
        match self {
            Constraint::Distance(.., v)
            | Constraint::DistanceToLine(.., v)
            | Constraint::Length(_, v)
            | Constraint::Radius(_, v)
            | Constraint::Angle(.., v) => Some(v),
            _ => None,
        }
    }

    /// The points, lines and circles it names.
    fn names(&self) -> (Vec<Pt>, Vec<LineId>, Vec<CircleId>) {
        use Constraint::*;
        match self {
            Coincident(p, q) | Distance(p, q, _) => (vec![*p, *q], vec![], vec![]),
            Horizontal(l) | Vertical(l) | Length(l, _) => (vec![], vec![*l], vec![]),
            Parallel(l, m) | Perpendicular(l, m) | EqualLength(l, m) | Angle(l, m, _) => (vec![], vec![*l, *m], vec![]),
            EqualRadius(c, d) | TangentCircles(c, d) => (vec![], vec![], vec![*c, *d]),
            Tangent(l, c) => (vec![], vec![*l], vec![*c]),
            PointOnLine(p, l) | DistanceToLine(p, l, _) => (vec![*p], vec![*l], vec![]),
            PointOnCircle(p, c) => (vec![*p], vec![], vec![*c]),
            Fixed(p, _) => (vec![*p], vec![], vec![]),
            Radius(c, _) => (vec![], vec![], vec![*c]),
        }
    }
}

/// A named value the dimensions may use: a plain value or a formula of the other parameters, as a Dynamic Component's
/// attribute.
#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub formula: String,
}

/// Why an edit was refused. The sketch is left as it was.
#[derive(Debug, Clone, PartialEq)]
pub enum SketchError {
    /// The constraints cannot all hold: these pull against each other (over-constrained).
    Conflict(Vec<ConstraintId>),
    /// A dimension's or a parameter's value could not be worked out, or is not a size.
    Value(String),
    /// The edit names something the sketch does not have, or cannot use that way.
    Invalid(&'static str),
}

impl std::fmt::Display for SketchError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            SketchError::Conflict(ids) => {
                write!(f, "These constraints can't all be true:")?;
                for id in ids {
                    write!(f, " #{}", id.0)?;
                }
                Ok(())
            }
            SketchError::Value(why) => write!(f, "{why}"),
            SketchError::Invalid(why) => write!(f, "{why}"),
        }
    }
}

/// How much a solved sketch can still move, and what over-constrains it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    /// Degrees of freedom: how many independent ways the sketch can still move (0: fully constrained).
    pub dof: usize,
    /// Constraints the others already imply: each holds, and any one of them may be taken away without freeing anything
    /// (taking away more than one may). Over-constrained, not in conflict: changing a dimension among them puts them in
    /// conflict.
    pub redundant: Vec<ConstraintId>,
    /// The points the constraints do not hold in place yet (under-constrained).
    pub free_points: Vec<PointId>,
    /// The circles and arcs whose radius or angles the constraints do not settle yet (their centres are points).
    pub free_circles: Vec<CircleId>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Circle {
    centre: PointId,
    /// Its radius' unknown.
    radius: usize,
    /// An arc's start angle's unknown; its end angle's follows. None for a full circle.
    angles: Option<usize>,
}

/// A sketch on a workplane: points, lines, circles and arcs in the plane's coordinates (metres), their constraints and
/// dimensions, and the parameters the dimensions use.
#[derive(Debug, Clone, PartialEq)]
pub struct Sketch {
    pub plane: Plane,
    /// The unknowns: points' coordinates, radii, arcs' angles (radians, counter-clockwise from the plane's `u` axis).
    x: Vec<f64>,
    /// Each point's first unknown (its u; its v follows).
    points: Vec<usize>,
    lines: Vec<[PointId; 2]>,
    circles: Vec<Circle>,
    constraints: Vec<(ConstraintId, Constraint)>,
    parameters: Vec<Parameter>,
    next: u32,
}

/// How much more a dragged point weighs than the rest when it cannot be held where it is dragged: it goes as near as the
/// constraints let it, the rest moving rather than it.
const DRAGGED_WEIGHT: f64 = 1e6;

impl Sketch {
    pub fn new(plane: Plane) -> Self {
        Sketch {
            plane,
            x: Vec::new(),
            points: Vec::new(),
            lines: Vec::new(),
            circles: Vec::new(),
            constraints: Vec::new(),
            parameters: Vec::new(),
            next: 1,
        }
    }

    pub fn point(&mut self, u: f64, v: f64) -> PointId {
        self.points.push(self.x.len());
        self.x.extend([u, v]);
        PointId(self.points.len() - 1)
    }

    /// A line between two of this sketch's points.
    ///
    /// # Panics
    /// When a point is not this sketch's (a point of another sketch is a mistake in the calling code).
    pub fn line(&mut self, a: PointId, b: PointId) -> LineId {
        self.own(&[a, b]);
        self.lines.push([a, b]);
        LineId(self.lines.len() - 1)
    }

    /// A circle round one of this sketch's points.
    ///
    /// # Panics
    /// When the centre is not this sketch's.
    pub fn circle(&mut self, centre: PointId, radius: f64) -> CircleId {
        self.own(&[centre]);
        self.circles.push(Circle { centre, radius: self.x.len(), angles: None });
        self.x.push(radius);
        CircleId(self.circles.len() - 1)
    }

    /// An arc around `centre`, counter-clockwise from the angle `start` to `end` (radians from the plane's `u` axis).
    ///
    /// # Panics
    /// When the centre is not this sketch's.
    pub fn arc(&mut self, centre: PointId, radius: f64, start: f64, end: f64) -> CircleId {
        self.own(&[centre]);
        let r = self.x.len();
        self.circles.push(Circle { centre, radius: r, angles: Some(r + 1) });
        self.x.extend([radius, start, end]);
        CircleId(self.circles.len() - 1)
    }

    /// Where a point is, in the plane's coordinates.
    pub fn position(&self, p: impl Into<Pt>) -> [f64; 2] {
        solve::position(self, p.into())
    }

    pub fn ends(&self, l: LineId) -> [PointId; 2] {
        self.lines[l.0]
    }

    pub fn centre(&self, c: CircleId) -> PointId {
        self.circles[c.0].centre
    }

    pub fn radius(&self, c: CircleId) -> f64 {
        self.x[self.circles[c.0].radius]
    }

    /// An arc's start and end angles (radians); None for a full circle.
    pub fn angles(&self, c: CircleId) -> Option<[f64; 2]> {
        self.circles[c.0].angles.map(|a| [self.x[a], self.x[a + 1]])
    }

    pub fn constraint(&self, id: ConstraintId) -> Option<&Constraint> {
        self.constraints.iter().find(|(i, _)| *i == id).map(|(_, c)| c)
    }

    /// Adds a constraint or a dimension and solves the sketch for it. Refused, and the sketch left as it was, when it
    /// cannot hold with the others.
    pub fn add(&mut self, c: Constraint) -> Result<ConstraintId, SketchError> {
        self.check(&c)?;
        let id = ConstraintId(self.next);
        self.next += 1;
        let mut new = self.clone();
        new.constraints.push((id, c));
        self.settle(new, &[], None)?;
        Ok(id)
    }

    /// Takes a constraint away (what it held is then free to move; nothing moves now). False when it is not there.
    pub fn remove(&mut self, id: ConstraintId) -> bool {
        let before = self.constraints.len();
        self.constraints.retain(|(i, _)| *i != id);
        self.constraints.len() < before
    }

    /// Gives a dimension a new value (see [`Constraint`]) and solves the sketch for it.
    pub fn set_dimension(&mut self, id: ConstraintId, value: &str) -> Result<(), SketchError> {
        let mut new = self.clone();
        let (_, c) =
            new.constraints.iter_mut().find(|(i, _)| *i == id).ok_or(SketchError::Invalid("that constraint isn't in this sketch"))?;
        *c.dimension_mut().ok_or(SketchError::Invalid("that constraint isn't a dimension"))? = value.to_string();
        self.settle(new, &[], None)
    }

    /// Sets a parameter (a new one, or a new value or formula for one there; names in any case) and solves the sketch for
    /// the dimensions that use it.
    pub fn set_parameter(&mut self, name: &str, formula: &str) -> Result<(), SketchError> {
        let mut chars = name.chars();
        let word = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_');
        if !word || name.eq_ignore_ascii_case("pi") {
            return Err(SketchError::Invalid("a parameter name starts with a letter and has only letters, digits, and _"));
        }
        let mut new = self.clone();
        // as the evaluator looks names up
        let key = name.to_lowercase();
        match new.parameters.iter_mut().find(|p| p.name.to_lowercase() == key) {
            Some(p) => p.formula = formula.to_string(),
            None => new.parameters.push(Parameter { name: name.to_string(), formula: formula.to_string() }),
        }
        self.settle(new, &[], None)
    }

    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }

    /// Drags a point to `to` and solves the sketch around it: held there when the constraints let it be there, otherwise
    /// as near as they let it, the rest of the sketch staying as near where it was as it can.
    pub fn drag(&mut self, p: PointId, to: [f64; 2]) -> Result<(), SketchError> {
        let i = *self.points.get(p.0).ok_or(SketchError::Invalid("that point isn't in this sketch"))?;
        let mut new = self.clone();
        new.x[i] = to[0];
        new.x[i + 1] = to[1];
        match self.settle(new.clone(), &[i, i + 1], None) {
            Err(SketchError::Conflict(_)) => self.settle(new, &[], Some(i)),
            done => done,
        }
    }

    /// The degrees of freedom left, the redundant constraints and what is still free to move, as the sketch stands.
    pub fn report(&self) -> Report {
        let values = self.values().expect("a sketch's dimensions work out: every edit checks them");
        let (dof, redundant, free) = solve::freedom(self, &values);
        Report {
            dof,
            redundant: redundant.into_iter().map(|k| self.constraints[k].0).collect(),
            free_points: (0..self.points.len()).filter(|&p| free[self.points[p]] || free[self.points[p] + 1]).map(PointId).collect(),
            free_circles: (0..self.circles.len())
                .filter(|&c| {
                    let k = self.circles[c];
                    free[k.radius] || k.angles.is_some_and(|a| free[a] || free[a + 1])
                })
                .map(CircleId)
                .collect(),
        }
    }

    /// The sketch as loose lines on its plane, for the model: each line, each arc in [`DEFAULT_ARC_SEGMENTS`] and each
    /// circle in [`DEFAULT_CIRCLE_SEGMENTS`] equal segments (so [`crate::curve`] knows them as arcs and circles again), with
    /// one vertex for the ends that are coincident. Points on no line or arc are not drawn.
    pub fn to_mesh(&self) -> Mesh {
        let set = self.joined();
        let mut mesh = Mesh::new();
        let mut vertex: HashMap<usize, u32> = HashMap::new();
        let mut at = |mesh: &mut Mesh, p: Pt| -> u32 {
            *vertex.entry(set(p)).or_insert_with(|| {
                let [u, v] = self.position(p);
                mesh.add_vertex(self.plane.to_world(u, v))
            })
        };
        for &[a, b] in &self.lines {
            let (a, b) = (at(&mut mesh, a.into()), at(&mut mesh, b.into()));
            if a != b {
                mesh.lines.push([a, b]);
            }
        }
        for (c, k) in self.circles.iter().enumerate() {
            let [cu, cv] = self.position(k.centre);
            let r = self.x[k.radius];
            let on = |t: f64| self.plane.to_world(cu + r * t.cos(), cv + r * t.sin());
            let ring: Vec<u32> = match k.angles {
                None => (0..DEFAULT_CIRCLE_SEGMENTS)
                    .map(|i| mesh.add_vertex(on(std::f64::consts::TAU * i as f64 / DEFAULT_CIRCLE_SEGMENTS as f64)))
                    .collect(),
                Some(a) => {
                    let (start, sweep) = (self.x[a], (self.x[a + 1] - self.x[a]).rem_euclid(std::f64::consts::TAU));
                    if sweep < 1e-9 {
                        continue;
                    }
                    let segments = DEFAULT_ARC_SEGMENTS;
                    let first = at(&mut mesh, Pt::Start(CircleId(c)));
                    let mut ring = vec![first];
                    ring.extend((1..segments).map(|i| mesh.add_vertex(on(start + sweep * i as f64 / segments as f64))));
                    ring.push(at(&mut mesh, Pt::End(CircleId(c))));
                    ring
                }
            };
            mesh.lines.extend(ring.windows(2).map(|w| [w[0], w[1]]));
            if k.angles.is_none() {
                mesh.lines.push([ring[ring.len() - 1], ring[0]]);
            }
        }
        mesh
    }

    /// Moves the vertices of `mesh`, made by [`Sketch::to_mesh`] before a re-solve, to where the sketch has them now: the
    /// same vertices, so their numbers and identities stay. False, and `mesh` untouched, when the sketch's lines have
    /// changed since (an entity or a coincidence added).
    pub fn update_mesh(&self, mesh: &mut Mesh) -> bool {
        let now = self.to_mesh();
        if now.lines != mesh.lines || now.positions.len() != mesh.positions.len() {
            return false;
        }
        mesh.positions = now.positions;
        true
    }

    /// Panics when a point is not this sketch's.
    fn own(&self, points: &[PointId]) {
        assert!(points.iter().all(|p| p.0 < self.points.len()), "a point not in this sketch: {points:?}");
    }

    /// Which points and arc ends are one: a number for each, the same for those that Coincident constraints join.
    fn joined(&self) -> impl Fn(Pt) -> usize {
        let n = self.points.len();
        let key = move |p: Pt| match p {
            Pt::Point(q) => q.0,
            Pt::Start(c) => n + 2 * c.0,
            Pt::End(c) => n + 2 * c.0 + 1,
        };
        let mut up: Vec<usize> = (0..n + 2 * self.circles.len()).collect();
        fn root(up: &mut [usize], mut i: usize) -> usize {
            while up[i] != i {
                up[i] = up[up[i]];
                i = up[i];
            }
            i
        }
        for (_, c) in &self.constraints {
            if let Constraint::Coincident(p, q) = c {
                let (a, b) = (root(&mut up, key(*p)), root(&mut up, key(*q)));
                up[a.max(b)] = a.min(b);
            }
        }
        let roots: Vec<usize> = (0..up.len()).map(|i| root(&mut up, i)).collect();
        move |p| roots[key(p)]
    }

    /// Refuses a constraint that names what this sketch does not have, or an end of a full circle.
    fn check(&self, c: &Constraint) -> Result<(), SketchError> {
        let (pts, lines, circles) = c.names();
        let missing = || SketchError::Invalid("the constraint uses something that isn't in this sketch");
        let circle = |k: CircleId| self.circles.get(k.0).ok_or_else(missing);
        for p in pts {
            match p {
                Pt::Point(q) => {
                    self.points.get(q.0).ok_or_else(missing)?;
                }
                Pt::Start(k) | Pt::End(k) => {
                    if circle(k)?.angles.is_none() {
                        return Err(SketchError::Invalid("a full circle has no ends. Use an arc instead"));
                    }
                }
            }
        }
        for l in lines {
            self.lines.get(l.0).ok_or_else(missing)?;
        }
        for k in circles {
            circle(k)?;
        }
        Ok(())
    }

    /// Every constraint's dimension (metres, radians for an angle; 0 for a geometric constraint), worked out from the
    /// parameters.
    fn values(&self) -> Result<Vec<f64>, SketchError> {
        let attrs: Vec<dynamic::Attribute> =
            self.parameters.iter().map(|p| dynamic::Attribute { name: p.name.clone(), formula: p.formula.clone(), label: None }).collect();
        let known = dynamic::evaluate(&attrs, &HashMap::new()).map_err(SketchError::Value)?;
        let mut look = |n: &str| known.get(n).cloned().ok_or(format!("there's no parameter called {n}"));
        self.constraints
            .iter()
            .map(|(_, c)| {
                let Some(text) = c.dimension() else { return Ok(0.0) };
                let v = dynamic::number(text, &mut look).map_err(|e| SketchError::Value(format!("The dimension {text}: {e}")))?;
                match c {
                    Constraint::Angle(..) => Ok(v.to_radians()),
                    _ if v > 0.0 => Ok(v),
                    _ => Err(SketchError::Value(format!("The dimension {text}: a size has to be more than 0"))),
                }
            })
            .collect()
    }

    /// How much each unknown's movement counts: an arc's angles by its radius squared (so a turn counts as far as its end
    /// moves), the point at `heavy` (its first unknown) by [`DRAGGED_WEIGHT`], the rest 1.
    fn weights(&self, heavy: Option<usize>) -> Vec<f64> {
        let mut w = vec![1.0; self.x.len()];
        for k in &self.circles {
            if let Some(a) = k.angles {
                let r2 = self.x[k.radius].powi(2).max(1e-12);
                w[a] = r2;
                w[a + 1] = r2;
            }
        }
        if let Some(i) = heavy {
            w[i] = DRAGGED_WEIGHT;
            w[i + 1] = DRAGGED_WEIGHT;
        }
        w
    }

    /// Solves `new` (this sketch with an edit made), the unknowns in `held` kept as they are, and keeps it; or leaves this
    /// sketch as it was.
    fn settle(&mut self, mut new: Sketch, held: &[usize], heavy: Option<usize>) -> Result<(), SketchError> {
        let values = new.values()?;
        let weights = new.weights(heavy);
        new.x = solve::solve(&new, &values, held, &weights)
            .map_err(|bad| SketchError::Conflict(bad.into_iter().map(|k| new.constraints[k].0).collect()))?;
        *self = new;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_PI_2, PI, TAU};

    const EXACT: f64 = 1e-9;

    fn near(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).abs() < EXACT && (a[1] - b[1]).abs() < EXACT
    }

    /// Four lines drawn by hand round a rough square, each with its own two ends, the ends of neighbours made one.
    fn four_sides(s: &mut Sketch, corners: [[f64; 2]; 4]) -> [LineId; 4] {
        let mut sides = [LineId(0); 4];
        for k in 0..4 {
            let (a, b) = (corners[k], corners[(k + 1) % 4]);
            let pa = s.point(a[0], a[1]);
            let pb = s.point(b[0] + 0.05, b[1] - 0.04);
            sides[k] = s.line(pa, pb);
        }
        for k in 0..4 {
            let end = s.ends(sides[k])[1];
            let next = s.ends(sides[(k + 1) % 4])[0];
            s.add(Constraint::Coincident(end.into(), next.into())).unwrap();
        }
        sides
    }

    fn corners(s: &Sketch, sides: &[LineId; 4]) -> [[f64; 2]; 4] {
        sides.map(|l| s.position(s.ends(l)[0]))
    }

    /// A square drawn by hand, held by coincident corners, a fixed corner, a horizontal bottom, parallel opposite sides,
    /// perpendicular neighbours, equal neighbours and a driving width of 4.
    fn square() -> (Sketch, [LineId; 4], ConstraintId) {
        let mut s = Sketch::new(Plane::ground());
        let sides = four_sides(&mut s, [[0.1, -0.1], [3.9, 0.2], [4.2, 3.8], [-0.2, 4.1]]);
        let [bottom, right, top, left] = sides;
        s.add(Constraint::Fixed(s.ends(bottom)[0].into(), [0.0, 0.0])).unwrap();
        s.add(Constraint::Horizontal(bottom)).unwrap();
        s.add(Constraint::Parallel(bottom, top)).unwrap();
        s.add(Constraint::Parallel(right, left)).unwrap();
        s.add(Constraint::Perpendicular(bottom, right)).unwrap();
        s.add(Constraint::EqualLength(bottom, right)).unwrap();
        let width = s.add(Constraint::Length(bottom, "4".into())).unwrap();
        (s, sides, width)
    }

    /// A rectangle drawn by hand with horizontal and vertical sides and its first corner fixed at the origin.
    fn rectangle() -> (Sketch, [LineId; 4]) {
        let mut s = Sketch::new(Plane::ground());
        let sides = four_sides(&mut s, [[0.0, 0.0], [3.8, 0.1], [4.1, 2.9], [0.2, 3.1]]);
        s.add(Constraint::Fixed(s.ends(sides[0])[0].into(), [0.0, 0.0])).unwrap();
        for (k, &l) in sides.iter().enumerate() {
            s.add(if k % 2 == 0 { Constraint::Horizontal(l) } else { Constraint::Vertical(l) }).unwrap();
        }
        (s, sides)
    }

    #[test]
    fn a_square_solves_again_with_right_corners_when_its_width_changes() {
        let (mut s, sides, width) = square();
        let got = corners(&s, &sides);
        for (p, want) in got.iter().zip([[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]]) {
            assert!(near(*p, want), "{got:?}");
        }
        assert_eq!(s.report(), Report::default(), "fully constrained, nothing redundant");
        s.set_dimension(width, "6").unwrap();
        let got = corners(&s, &sides);
        for (p, want) in got.iter().zip([[0.0, 0.0], [6.0, 0.0], [6.0, 6.0], [0.0, 6.0]]) {
            assert!(near(*p, want), "{got:?}");
        }
        // every corner a right angle, every end of a side on its neighbour's
        for k in 0..4 {
            let [a, b] = s.ends(sides[k]).map(|p| s.position(p));
            let [c, d] = s.ends(sides[(k + 1) % 4]).map(|p| s.position(p));
            assert!(near(b, c));
            let dot = (b[0] - a[0]) * (d[0] - c[0]) + (b[1] - a[1]) * (d[1] - c[1]);
            assert!(dot.abs() < EXACT, "corner {k}: {dot}");
        }
        assert_eq!(s.report().dof, 0);
    }

    #[test]
    fn a_width_change_moves_only_what_it_must() {
        let (mut s, sides) = rectangle();
        let width = s.add(Constraint::Length(sides[0], "4".into())).unwrap();
        let height = corners(&s, &sides)[2][1];
        s.set_dimension(width, "7").unwrap();
        let got = corners(&s, &sides);
        for (p, want) in got.iter().zip([[0.0, 0.0], [7.0, 0.0], [7.0, height], [0.0, height]]) {
            assert!(near(*p, want), "the free height stays as it was: {got:?}");
        }
    }

    #[test]
    fn a_parameter_drives_two_dimensions() {
        let (mut s, sides) = rectangle();
        s.set_parameter("width", "4").unwrap();
        s.add(Constraint::Length(sides[0], "width".into())).unwrap();
        let height = s.add(Constraint::Length(sides[1], "=Width/2".into())).unwrap();
        assert!(near(corners(&s, &sides)[2], [4.0, 2.0]));
        assert_eq!(s.report().dof, 0);
        s.set_parameter("WIDTH", "6").unwrap();
        assert!(near(corners(&s, &sides)[2], [6.0, 3.0]), "{:?}", corners(&s, &sides));
        assert_eq!(s.parameters().len(), 1, "the name in any case is the same parameter");
        s.set_parameter("width", "300mm").unwrap();
        assert!(near(corners(&s, &sides)[2], [0.3, 0.15]));
        // a parameter of parameters
        s.set_parameter("depth", "2").unwrap();
        s.set_parameter("width", "=depth*5").unwrap();
        assert!(near(corners(&s, &sides)[2], [10.0, 5.0]));
        // what cannot be worked out changes nothing
        let before = s.clone();
        assert!(matches!(s.set_parameter("width", "=nothing+1"), Err(SketchError::Value(_))));
        assert!(matches!(s.set_parameter("width", "0"), Err(SketchError::Value(_))), "no side of no length");
        assert!(matches!(s.set_parameter("2wide", "1"), Err(SketchError::Invalid(_))));
        assert_eq!(s, before);
        // names past ASCII are the same in any case too
        s.set_parameter("Höhe", "1").unwrap();
        s.set_dimension(height, "höhe").unwrap();
        s.set_parameter("HÖHE", "3").unwrap();
        assert!(near(corners(&s, &sides)[2], [10.0, 3.0]), "{:?}", corners(&s, &sides));
        assert_eq!(s.parameters().len(), 3);
    }

    #[test]
    fn a_conflicting_dimension_is_named_and_changes_nothing() {
        let (mut s, sides, width) = square();
        let before = corners(&s, &sides);
        let Err(SketchError::Conflict(ids)) = s.add(Constraint::Length(sides[1], "5".into())) else { panic!("a side of 5 cannot be") };
        assert!(ids.contains(&width), "{ids:?}");
        let refused = *ids.iter().max().unwrap();
        assert!(s.constraint(refused).is_none(), "the refused constraint is not kept");
        assert_eq!(corners(&s, &sides), before);
        assert!(SketchError::Conflict(ids).to_string().contains(&format!("#{}", width.0)));
        // the same length again only repeats what holds: kept, and reported with what else any one of them would hold (the
        // sides parallel and the width as long, the top as long: from the rest, each follows)
        let again = s.add(Constraint::Length(sides[2], "4".into())).unwrap();
        assert!(again > refused, "a refused number is not given out again");
        let r = s.report();
        assert_eq!(r.dof, 0);
        let implied: Vec<&Constraint> = r.redundant.iter().map(|&id| s.constraint(id).unwrap()).collect();
        assert_eq!(
            implied,
            [&Constraint::Parallel(sides[1], sides[3]), &Constraint::Length(sides[0], "4".into()), s.constraint(again).unwrap()]
        );
        assert_eq!(r.redundant[1..], [width, again]);
        // now a new width pulls against it
        let Err(SketchError::Conflict(ids)) = s.set_dimension(width, "6") else { panic!("the top is held at 4") };
        assert!(ids.contains(&width) && ids.contains(&again), "{ids:?}");
        assert_eq!(corners(&s, &sides), before);
        assert!(s.remove(again));
        s.set_dimension(width, "6").unwrap();
        assert!(near(corners(&s, &sides)[2], [6.0, 6.0]));
    }

    #[test]
    fn a_triangle_that_cannot_close_is_reported() {
        let mut s = Sketch::new(Plane::ground());
        let [a, b, c] = [s.point(0.0, 0.0), s.point(2.8, 0.3), s.point(3.1, 3.7)];
        s.add(Constraint::Fixed(a.into(), [0.0, 0.0])).unwrap();
        let ab = s.add(Constraint::Distance(a.into(), b.into(), "3".into())).unwrap();
        let bc = s.add(Constraint::Distance(b.into(), c.into(), "4".into())).unwrap();
        let ca = s.add(Constraint::Distance(c.into(), a.into(), "5".into())).unwrap();
        let before = s.clone();
        let Err(SketchError::Conflict(mut ids)) = s.set_dimension(ca, "8") else { panic!("3 + 4 does not reach 8") };
        ids.sort();
        assert_eq!(ids, vec![ab, bc, ca]);
        assert_eq!(s, before);
        assert_eq!(s.report().dof, 1, "free to turn about the fixed corner");
    }

    #[test]
    fn a_line_of_no_length_has_no_direction_to_be_parallel_with() {
        let mut s = Sketch::new(Plane::ground());
        let [a, b, c, d] = [s.point(0.0, 0.0), s.point(1.0, 0.0), s.point(7.0, 0.0), s.point(7.0, 0.0)];
        let (side, dot) = (s.line(a, b), s.line(c, d));
        let Err(SketchError::Conflict(ids)) = s.add(Constraint::Parallel(side, dot)) else { panic!("no direction") };
        assert_eq!(ids.len(), 1, "the parallel: {ids:?}");
        assert!(s.constraint(ids[0]).is_none());
    }

    #[test]
    fn what_the_constraints_leave_free_is_reported() {
        let (mut s, sides) = rectangle();
        let width = s.add(Constraint::Length(sides[0], "4".into())).unwrap();
        let r = s.report();
        assert_eq!(r.dof, 1, "the height");
        // the four points along the top
        let top: Vec<PointId> = vec![s.ends(sides[1])[1], s.ends(sides[2])[0], s.ends(sides[2])[1], s.ends(sides[3])[0]];
        assert_eq!(r.free_points, top);
        assert!(r.redundant.is_empty() && r.free_circles.is_empty());
        assert!(s.remove(width));
        assert!(!s.remove(width));
        assert_eq!(s.report().dof, 2);
        let free = s.point(9.0, 9.0);
        assert_eq!(s.report().dof, 4, "a point on its own has two");
        assert!(s.report().free_points.contains(&free));
    }

    #[test]
    fn a_dragged_corner_goes_where_it_may_and_the_rest_follows() {
        let (mut s, sides) = rectangle();
        s.add(Constraint::Length(sides[0], "4".into())).unwrap();
        let corner = s.ends(sides[1])[1];
        // the height is free: held exactly where it is dragged
        s.drag(corner, [4.0, 5.0]).unwrap();
        let got = corners(&s, &sides);
        for (p, want) in got.iter().zip([[0.0, 0.0], [4.0, 0.0], [4.0, 5.0], [0.0, 5.0]]) {
            assert!(near(*p, want), "{got:?}");
        }
        // the width is not: as near as the constraints let it, every constraint holding
        s.drag(corner, [7.0, 6.0]).unwrap();
        let got = corners(&s, &sides);
        assert!(near(got[1], [4.0, 0.0]) && (got[2][0] - 4.0).abs() < EXACT, "{got:?}");
        assert!((got[2][1] - 6.0).abs() < 1e-4, "{got:?}");
        assert!((got[3][1] - got[2][1]).abs() < EXACT && got[3][0].abs() < EXACT, "{got:?}");
        // a fixed corner stays
        let fixed = s.ends(sides[0])[0];
        s.drag(fixed, [1.0, 1.0]).unwrap();
        assert!(near(s.position(fixed), [0.0, 0.0]));
    }

    /// A corner rounded by an arc: a horizontal line from the fixed origin, an arc tangent to it at its end, and a vertical
    /// line tangent to the arc at its other end, up to the fixed point (5, 5).
    fn rounded_corner() -> (Sketch, [LineId; 2], CircleId, ConstraintId) {
        let mut s = Sketch::new(Plane::ground());
        let (p0, p1) = (s.point(0.0, 0.0), s.point(3.8, 0.1));
        let (p2, p3) = (s.point(5.1, 1.0), s.point(5.0, 5.0));
        let (bottom, side) = (s.line(p0, p1), s.line(p2, p3));
        let o = s.point(4.1, 0.9);
        let arc = s.arc(o, 0.9, -1.5, 0.1);
        for c in [
            Constraint::Fixed(p0.into(), [0.0, 0.0]),
            Constraint::Fixed(p3.into(), [5.0, 5.0]),
            Constraint::Horizontal(bottom),
            Constraint::Vertical(side),
            Constraint::Coincident(p1.into(), Pt::Start(arc)),
            Constraint::Coincident(p2.into(), Pt::End(arc)),
            Constraint::Tangent(bottom, arc),
            Constraint::Tangent(side, arc),
        ] {
            s.add(c).unwrap();
        }
        let radius = s.add(Constraint::Radius(arc, "1".into())).unwrap();
        (s, [bottom, side], arc, radius)
    }

    /// Whether two angles point the same way.
    fn same_angle(a: f64, b: f64) -> bool {
        let d = (a - b).rem_euclid(TAU);
        d.min(TAU - d) < EXACT
    }

    #[test]
    fn a_rounded_corner_stays_tangent_when_its_radius_changes() {
        let (mut s, [bottom, side], arc, radius) = rounded_corner();
        assert!(near(s.position(s.centre(arc)), [4.0, 1.0]));
        assert!(near(s.position(s.ends(bottom)[1]), [4.0, 0.0]) && near(s.position(s.ends(side)[0]), [5.0, 1.0]));
        assert_eq!(s.report(), Report::default());
        s.set_dimension(radius, "2").unwrap();
        // tangent to y = 0 and x = 5 with radius 2: centre (3, 2), touching at (3, 0) and (5, 2)
        assert!(near(s.position(s.centre(arc)), [3.0, 2.0]), "{:?}", s.position(s.centre(arc)));
        assert!(near(s.position(s.ends(bottom)[1]), [3.0, 0.0]));
        assert!(near(s.position(s.ends(side)[0]), [5.0, 2.0]));
        assert!(near(s.position(Pt::Start(arc)), [3.0, 0.0]) && near(s.position(Pt::End(arc)), [5.0, 2.0]));
        let [a0, a1] = s.angles(arc).unwrap();
        assert!(same_angle(a0, -FRAC_PI_2) && same_angle(a1, 0.0), "{a0} {a1}");
        assert!((s.radius(arc) - 2.0).abs() < EXACT);
    }

    #[test]
    fn two_arcs_stay_tangent_when_one_grows() {
        let mut s = Sketch::new(Plane::ground());
        let (o1, o2) = (s.point(0.1, -0.1), s.point(3.2, 0.1));
        let first = s.arc(o1, 0.9, -FRAC_PI_2, 0.05);
        let second = s.arc(o2, 2.1, FRAC_PI_2, 3.1);
        let centres = s.line(o1, o2);
        s.add(Constraint::Fixed(o1.into(), [0.0, 0.0])).unwrap();
        s.add(Constraint::Horizontal(centres)).unwrap();
        s.add(Constraint::Radius(first, "1".into())).unwrap();
        let r2 = s.add(Constraint::Radius(second, "2".into())).unwrap();
        s.add(Constraint::TangentCircles(first, second)).unwrap();
        s.add(Constraint::Coincident(Pt::End(first), Pt::End(second))).unwrap();
        assert!(near(s.position(o2), [3.0, 0.0]) && near(s.position(Pt::End(first)), [1.0, 0.0]));
        let r = s.report();
        assert_eq!((r.dof, r.free_circles.clone()), (2, vec![first, second]), "each arc's free start");
        assert!(r.free_points.is_empty());
        let starts = [s.angles(first).unwrap()[0], s.angles(second).unwrap()[0]];
        s.set_dimension(r2, "3").unwrap();
        // touching from outside: the centres 1 + 3 apart, the shared end where they touch
        assert!(near(s.position(o2), [4.0, 0.0]), "{:?}", s.position(o2));
        assert!(near(s.position(Pt::End(first)), [1.0, 0.0]) && near(s.position(Pt::End(second)), [1.0, 0.0]));
        assert_eq!([s.angles(first).unwrap()[0], s.angles(second).unwrap()[0]], starts, "the free starts did not move");
        // a full circle has no ends
        let o = s.point(9.0, 9.0);
        let full = s.circle(o, 1.0);
        assert!(matches!(s.add(Constraint::Coincident(o.into(), Pt::End(full))), Err(SketchError::Invalid(_))));
    }

    #[test]
    fn circles_touch_lines_and_each_other_anywhere_along_them() {
        let mut s = Sketch::new(Plane::ground());
        let (p0, p1, p2) = (s.point(0.0, 0.0), s.point(5.0, 0.1), s.point(-0.1, 3.0));
        let (bottom, left) = (s.line(p0, p1), s.line(p0, p2));
        s.add(Constraint::Fixed(p0.into(), [0.0, 0.0])).unwrap();
        s.add(Constraint::Horizontal(bottom)).unwrap();
        s.add(Constraint::Vertical(left)).unwrap();
        // a circle in the corner, touching both lines
        let ck = s.point(1.2, 0.8);
        let k = s.circle(ck, 0.9);
        s.add(Constraint::Tangent(bottom, k)).unwrap();
        s.add(Constraint::Tangent(left, k)).unwrap();
        let rk = s.add(Constraint::Radius(k, "1".into())).unwrap();
        assert!(near(s.position(ck), [1.0, 1.0]), "{:?}", s.position(ck));
        // one beside it on the floor, touching it from outside
        let cm = s.point(3.2, 1.1);
        let m = s.circle(cm, 1.1);
        s.add(Constraint::TangentCircles(k, m)).unwrap();
        s.add(Constraint::Tangent(bottom, m)).unwrap();
        s.add(Constraint::Radius(m, "1".into())).unwrap();
        assert!(near(s.position(cm), [3.0, 1.0]), "{:?}", s.position(cm));
        // and one inside it, touching it from inside, free to roll round
        let cn = s.point(1.3, 1.0);
        let n = s.circle(cn, 0.4);
        s.add(Constraint::TangentCircles(k, n)).unwrap();
        s.add(Constraint::Radius(n, "0.5".into())).unwrap();
        let gap = |s: &Sketch, a: PointId, b: PointId| {
            let ([x0, y0], [x1, y1]) = (s.position(a), s.position(b));
            (x1 - x0).hypot(y1 - y0)
        };
        assert!((gap(&s, ck, cn) - 0.5).abs() < EXACT);
        assert_eq!(s.report().dof, 3, "the two lines' far ends and where the inner circle has rolled to");
        s.set_dimension(rk, "2").unwrap();
        // the corner circle at (2, 2); the floor one 3 from it at height 1: x = 2 + sqrt(9 - 1)
        assert!(near(s.position(ck), [2.0, 2.0]), "{:?}", s.position(ck));
        assert!(near(s.position(cm), [2.0 + 8f64.sqrt(), 1.0]), "{:?}", s.position(cm));
        assert!((gap(&s, ck, cn) - 1.5).abs() < EXACT, "inside, 2 - 0.5 from the centre");
    }

    #[test]
    fn points_go_on_lines_and_circles_and_lines_meet_at_an_angle() {
        let mut s = Sketch::new(Plane::ground());
        let (a, b, c) = (s.point(0.0, 0.0), s.point(2.0, 0.2), s.point(0.3, 1.9));
        let (base, arm) = (s.line(a, b), s.line(a, c));
        s.add(Constraint::Fixed(a.into(), [0.0, 0.0])).unwrap();
        s.add(Constraint::Horizontal(base)).unwrap();
        s.add(Constraint::Length(base, "2".into())).unwrap();
        s.add(Constraint::Length(arm, "2".into())).unwrap();
        s.add(Constraint::Angle(base, arm, "60".into())).unwrap();
        assert!(near(s.position(c), [1.0, 3f64.sqrt()]), "{:?}", s.position(c));
        // a circle through the three corners has its centre at the middle of the equilateral triangle
        let o = s.point(1.1, 0.5);
        let ring = s.circle(o, 1.0);
        for p in [a, b, c] {
            s.add(Constraint::PointOnCircle(p.into(), ring)).unwrap();
        }
        assert!(near(s.position(o), [1.0, 1.0 / 3f64.sqrt()]) && (s.radius(ring) - 2.0 / 3f64.sqrt()).abs() < EXACT);
        // a point on the base's line, half a metre from the arm's
        let p = s.point(1.5, 0.3);
        s.add(Constraint::PointOnLine(p.into(), base)).unwrap();
        s.add(Constraint::DistanceToLine(p.into(), arm, "0.5".into())).unwrap();
        assert!((s.position(p)[0] - 0.5 / (PI / 3.0).sin()).abs() < EXACT && s.position(p)[1].abs() < EXACT);
        assert_eq!(s.report().dof, 0);
        // equal radii and a vertical line
        let q = s.point(5.0, 0.0);
        let other = s.circle(q, 0.4);
        s.add(Constraint::EqualRadius(ring, other)).unwrap();
        assert!((s.radius(other) - s.radius(ring)).abs() < EXACT);
        let up = s.point(5.2, 3.0);
        let mast = s.line(q, up);
        s.add(Constraint::Vertical(mast)).unwrap();
        assert!((s.position(up)[0] - s.position(q)[0]).abs() < EXACT);
    }

    /// Whether the radius from `o` to `p` is square to the line from `a` to `b`.
    fn square_to(o: [f64; 2], p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
        ((p[0] - o[0]) * (b[0] - a[0]) + (p[1] - o[1]) * (b[1] - a[1])).abs() < EXACT
    }

    fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
        (b[0] - a[0]).hypot(b[1] - a[1])
    }

    #[test]
    fn circles_touch_where_another_arcs_end_lies_on_both() {
        let mut s = Sketch::new(Plane::ground());
        let (oc, oe, ox) = (s.point(0.0, 0.0), s.point(3.0, 0.0), s.point(1.0, 2.0));
        let (c, e) = (s.circle(oc, 1.0), s.circle(oe, 2.0));
        let x = s.arc(ox, 2.0, -1.6, 0.0);
        s.add(Constraint::PointOnCircle(Pt::Start(x), c)).unwrap();
        s.add(Constraint::PointOnCircle(Pt::Start(x), e)).unwrap();
        s.add(Constraint::TangentCircles(c, e)).unwrap();
        let (p, a, b) = (s.position(Pt::Start(x)), s.position(oc), s.position(oe));
        assert!((distance(a, p) - s.radius(c)).abs() < EXACT && (distance(b, p) - s.radius(e)).abs() < EXACT);
        assert!((distance(a, b) - (s.radius(c) + s.radius(e))).abs() < EXACT, "touching from outside at the arc's start");
        // a line touching a circle where a third arc starts: the line's ends, the circle and that arc's start are read together
        let (a, b) = (s.point(-5.0, -4.0), s.point(5.0, -4.1));
        let floor = s.line(a, b);
        let (oy, oz) = (s.point(0.1, -3.1), s.point(-1.0, -3.9));
        let y = s.circle(oy, 0.9);
        let z = s.arc(oz, 1.0, 0.1, 1.5);
        s.add(Constraint::PointOnLine(Pt::Start(z), floor)).unwrap();
        s.add(Constraint::PointOnCircle(Pt::Start(z), y)).unwrap();
        s.add(Constraint::Tangent(floor, y)).unwrap();
        let (o, p) = (s.position(oy), s.position(Pt::Start(z)));
        let (a, b) = (s.position(a), s.position(b));
        assert!(square_to(o, p, a, b) && (distance(o, p) - s.radius(y)).abs() < EXACT, "{o:?} {p:?}");
        assert!(s.report().redundant.is_empty(), "touching is more than being on both");
    }

    #[test]
    fn a_point_put_on_the_line_and_the_circle_is_where_they_touch() {
        let mut s = Sketch::new(Plane::ground());
        let (a, b) = (s.point(0.0, 0.0), s.point(5.0, 0.0));
        let floor = s.line(a, b);
        s.add(Constraint::Fixed(a.into(), [0.0, 0.0])).unwrap();
        s.add(Constraint::Fixed(b.into(), [5.0, 0.0])).unwrap();
        let o = s.point(2.05, 1.1);
        let k = s.circle(o, 0.9);
        let p = s.point(2.1, 0.05);
        s.add(Constraint::PointOnLine(p.into(), floor)).unwrap();
        s.add(Constraint::PointOnCircle(p.into(), k)).unwrap();
        s.add(Constraint::Tangent(floor, k)).unwrap();
        s.add(Constraint::Radius(k, "1".into())).unwrap();
        let (o, p) = (s.position(o), s.position(p));
        assert!((o[0] - p[0]).abs() < EXACT && p[1].abs() < EXACT && (o[1] - 1.0).abs() < EXACT, "{o:?} {p:?}");
        // an arc whose start is put on the line touches it there
        let q = s.point(3.9, 0.8);
        let arc = s.arc(q, 0.8, -1.4, 0.5);
        s.add(Constraint::PointOnLine(Pt::Start(arc), floor)).unwrap();
        s.add(Constraint::Tangent(floor, arc)).unwrap();
        s.add(Constraint::Radius(arc, "1".into())).unwrap();
        let (q, p) = (s.position(q), s.position(Pt::Start(arc)));
        assert!((q[0] - p[0]).abs() < EXACT && p[1].abs() < EXACT && (q[1] - 1.0).abs() < EXACT, "{q:?} {p:?}");
    }

    /// A base from the fixed origin, horizontal, 2 long, and a line from `c` to `d` beside it.
    fn base_and_arm(c: [f64; 2], d: [f64; 2]) -> (Sketch, LineId, LineId) {
        let mut s = Sketch::new(Plane::ground());
        let (a, b) = (s.point(0.0, 0.0), s.point(2.0, 0.0));
        let base = s.line(a, b);
        s.add(Constraint::Fixed(a.into(), [0.0, 0.0])).unwrap();
        s.add(Constraint::Horizontal(base)).unwrap();
        s.add(Constraint::Length(base, "2".into())).unwrap();
        let (c, d) = (s.point(c[0], c[1]), s.point(d[0], d[1]));
        let arm = s.line(c, d);
        (s, base, arm)
    }

    #[test]
    fn lines_drawn_square_or_in_line_turn_to_the_angle_asked() {
        let ends = |s: &Sketch, l: LineId| s.ends(l).map(|p| s.position(p));
        // an arm drawn exactly square to the base is made parallel to it
        let (mut s, base, arm) = base_and_arm([3.0, 0.0], [3.0, 2.0]);
        s.add(Constraint::Parallel(base, arm)).unwrap();
        let [c, d] = ends(&s, arm);
        assert!((c[1] - d[1]).abs() < EXACT && distance(c, d) > 0.5, "{c:?} {d:?}");
        let held = |s: &Sketch, base| {
            let [a, b] = ends(s, base);
            near(a, [0.0, 0.0]) && near(b, [2.0, 0.0])
        };
        assert!(held(&s, base));
        // one drawn exactly along it is made square to it, by a perpendicular or an angle of 90
        let square: [fn(LineId, LineId) -> Constraint; 2] = [Constraint::Perpendicular, |k, m| Constraint::Angle(k, m, "90".into())];
        for make in square {
            let (mut s, base, arm) = base_and_arm([0.0, 1.0], [2.0, 1.0]);
            s.add(make(base, arm)).unwrap();
            let [c, d] = ends(&s, arm);
            assert!((c[0] - d[0]).abs() < EXACT && distance(c, d) > 0.5, "{c:?} {d:?}");
            assert!(held(&s, base));
        }
    }

    #[test]
    fn what_is_drawn_square_to_a_tangent_turns_to_touch() {
        // a line drawn straight into the centre of the arc it ends on (exactly: the arc starts at its angle 0)
        let mut s = Sketch::new(Plane::ground());
        let (a, b) = (s.point(10.0, 0.0), s.point(6.0, 0.0));
        let lead = s.line(a, b);
        let o = s.point(5.0, 0.0);
        let arc = s.arc(o, 1.0, 0.0, 2.0);
        s.add(Constraint::Fixed(a.into(), [10.0, 0.0])).unwrap();
        s.add(Constraint::Horizontal(lead)).unwrap();
        s.add(Constraint::Coincident(b.into(), Pt::Start(arc))).unwrap();
        s.add(Constraint::Radius(arc, "1".into())).unwrap();
        s.add(Constraint::Tangent(lead, arc)).unwrap();
        let (o, b) = (s.position(o), s.position(b));
        assert!((o[0] - b[0]).abs() < EXACT && ((o[1] - b[1]).abs() - 1.0).abs() < EXACT, "{o:?} {b:?}");
        // two circles through one point, crossing square to each other there
        let (o1, o2, p) = (s.point(20.0, 0.0), s.point(21.0, 2.0), s.point(21.0, 0.0));
        let (first, second) = (s.circle(o1, 1.0), s.circle(o2, 2.0));
        s.add(Constraint::Fixed(o1.into(), [20.0, 0.0])).unwrap();
        s.add(Constraint::Radius(first, "1".into())).unwrap();
        s.add(Constraint::Radius(second, "2".into())).unwrap();
        s.add(Constraint::PointOnCircle(p.into(), first)).unwrap();
        s.add(Constraint::PointOnCircle(p.into(), second)).unwrap();
        s.add(Constraint::TangentCircles(first, second)).unwrap();
        let gap = distance(s.position(o1), s.position(o2));
        assert!((gap - 3.0).abs() < EXACT || (gap - 1.0).abs() < EXACT, "touching from outside or inside: {gap}");
    }

    #[test]
    fn two_points_at_one_place_are_pulled_apart_by_a_distance() {
        let mut s = Sketch::new(Plane::ground());
        let (a, b) = (s.point(1.0, 1.0), s.point(1.0, 1.0));
        s.add(Constraint::Fixed(a.into(), [1.0, 1.0])).unwrap();
        s.add(Constraint::Distance(a.into(), b.into(), "2".into())).unwrap();
        assert!(near(s.position(a), [1.0, 1.0]) && (distance(s.position(a), s.position(b)) - 2.0).abs() < EXACT);
        // and a line of no length is given one
        let (c, d) = (s.point(5.0, 5.0), s.point(5.0, 5.0));
        let l = s.line(c, d);
        s.add(Constraint::Length(l, "3".into())).unwrap();
        assert!((distance(s.position(c), s.position(d)) - 3.0).abs() < EXACT);
    }

    #[test]
    fn only_what_the_others_imply_is_redundant() {
        let mut s = Sketch::new(Plane::ground());
        let (p, q) = (s.point(0.0, 0.0), s.point(2.0, 0.0));
        let l = s.line(p, q);
        s.add(Constraint::Fixed(p.into(), [0.0, 0.0])).unwrap();
        let flat = s.add(Constraint::Horizontal(l)).unwrap();
        s.add(Constraint::Fixed(q.into(), [2.0, 0.0])).unwrap();
        // the second end's fixing still holds it along the line: the two fixed ends imply the horizontal
        assert_eq!(s.report(), Report { redundant: vec![flat], ..Report::default() });
        assert!(s.remove(flat));
        assert_eq!(s.report(), Report::default(), "taking it away frees nothing");
    }

    #[test]
    fn an_arc_end_and_a_point_joined_to_it_meet_half_way() {
        // a turn of the arc counts as far as its end moves, whatever the radius: the end and the point each go half way
        for r in [10.0, 0.1] {
            let mut s = Sketch::new(Plane::ground());
            let o = s.point(0.0, 0.0);
            let arc = s.arc(o, r, -0.1, 1.0);
            s.add(Constraint::Fixed(o.into(), [0.0, 0.0])).unwrap();
            s.add(Constraint::Radius(arc, r.to_string())).unwrap();
            let p = s.point(r * 0.1f64.cos(), r * 0.1f64.sin());
            s.add(Constraint::Coincident(Pt::Start(arc), p.into())).unwrap();
            let start = s.angles(arc).unwrap()[0];
            assert!(start.abs() < 1e-3, "radius {r}: met at {start}");
        }
    }

    #[test]
    #[should_panic(expected = "not in this sketch")]
    fn a_line_to_a_point_of_another_sketch_is_a_mistake() {
        let mut other = Sketch::new(Plane::ground());
        for _ in 0..6 {
            other.point(0.0, 0.0);
        }
        let far = other.point(1.0, 1.0);
        let mut s = Sketch::new(Plane::ground());
        let a = s.point(0.0, 0.0);
        s.line(a, far);
    }

    #[test]
    fn the_sketch_gives_lines_and_arcs_that_keep_their_vertices() {
        let (mut s, _, _, radius) = rounded_corner();
        let mut m = s.to_mesh();
        // two lines' four ends (two shared with the arc) and the arc's 11 corners between its ends
        assert_eq!(m.positions.len(), 4 + 11);
        assert_eq!(m.lines.len(), 2 + 12);
        let ring: Vec<u32> = m.lines[2..].iter().map(|l| l[0]).collect();
        let c = crate::curve::curve_through(&m, ring[3], ring[4]).expect("the arc is one curve");
        assert_eq!((c.segments(), c.closed), (12, false));
        assert!((c.radius - 1.0).abs() < EXACT && (c.sweep - FRAC_PI_2).abs() < EXACT);
        assert!((0..3).all(|i| (c.center[i] - [4.0, 1.0, 0.0][i]).abs() < EXACT));
        for v in 0..m.positions.len() as u32 {
            m.set_vertex_id(v, 100 + v as u64);
        }
        s.set_dimension(radius, "2").unwrap();
        assert!(s.update_mesh(&mut m));
        assert_eq!(m.vertex_id(7), 107, "the same vertices");
        let c = crate::curve::curve_through(&m, ring[3], ring[4]).unwrap();
        assert!((c.radius - 2.0).abs() < EXACT && (0..3).all(|i| (c.center[i] - [3.0, 2.0, 0.0][i]).abs() < EXACT));
        // a new line changes what there is: the old mesh is not this sketch's any more
        let (a, b) = (s.point(0.0, 9.0), s.point(1.0, 9.0));
        s.line(a, b);
        assert!(!s.update_mesh(&mut m));
        // on a wall the sketch stands in the wall's plane
        let wall = Plane::from_point_normal([0.0, 2.0, 0.0], [0.0, 1.0, 0.0]).unwrap();
        let mut w = Sketch::new(wall);
        let (a, b) = (w.point(0.0, 0.0), w.point(1.0, 1.0));
        w.line(a, b);
        let o = w.point(3.0, 0.0);
        w.circle(o, 0.5);
        let m = w.to_mesh();
        assert_eq!((m.positions.len(), m.lines.len()), (2 + DEFAULT_CIRCLE_SEGMENTS as usize, 1 + DEFAULT_CIRCLE_SEGMENTS as usize));
        assert!(m.positions.iter().all(|p| (p[1] - 2.0).abs() < EXACT));
    }
}
