//! Walk test logic on the walk-attribute grid (`attr[cx*256+cz]`, bit 0 = blocked): path search, collision movement,
//! path following. Pure and frame-rate independent so the viewport and the MCP path tool share it.
use crate::mcl::{ATTR_BLOCKED, A_DIM, CELL};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub type Cell = (i32, i32);

/// Map edge in world units (cells 0..255).
pub const WORLD: f32 = A_DIM as f32 * CELL;
/// Longest distance one collision substep may cover; keeps fast frames from jumping over a one-cell wall.
const SUBSTEP: f32 = 20.0;
/// Float slack in world units when comparing distances at map coordinates (f32 spacing is ~0.002 up there).
const STRIDE_TOL: f32 = 0.05;

pub fn in_map(c: Cell) -> bool {
    (0..A_DIM as i32).contains(&c.0) && (0..A_DIM as i32).contains(&c.1)
}

/// Walkable = inside the map and bit 0 clear. The map edge counts as a wall.
pub fn walkable(attr: &[u32], c: Cell) -> bool {
    in_map(c) && attr.get(c.0 as usize * A_DIM + c.1 as usize).map_or(false, |a| a & ATTR_BLOCKED == 0)
}

pub fn cell_of(x: f32, z: f32) -> Cell {
    ((x / CELL).floor() as i32, (z / CELL).floor() as i32)
}

pub fn cell_centre(c: Cell) -> [f32; 2] {
    [(c.0 as f32 + 0.5) * CELL, (c.1 as f32 + 0.5) * CELL]
}

#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    /// Start cell first, goal cell last.
    pub cells: Vec<Cell>,
    /// Centre-to-centre length in world units.
    pub length: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PathError {
    OutOfMap(Cell),
    StartBlocked(Cell),
    GoalBlocked(Cell),
    /// Both ends are walkable but not connected; `explored` = cells reachable from the start.
    NoRoute { explored: usize },
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PathError::OutOfMap(c) => write!(f, "cell ({},{}) is outside the map (cells 0..{})", c.0, c.1, A_DIM - 1),
            PathError::StartBlocked(c) => write!(f, "start cell ({},{}) is blocked", c.0, c.1),
            PathError::GoalBlocked(c) => write!(f, "target cell ({},{}) is blocked", c.0, c.1),
            PathError::NoRoute { explored } => write!(f, "no walkable route ({} cells are reachable from the start)", explored),
        }
    }
}

const DIRS: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];
const COST_STRAIGHT: u32 = 10;
const COST_DIAG: u32 = 14; // ~10 * sqrt(2)

fn octile(a: Cell, b: Cell) -> u32 {
    let (dx, dz) = ((a.0 - b.0).unsigned_abs(), (a.1 - b.1).unsigned_abs());
    COST_STRAIGHT * dx.max(dz) + (COST_DIAG - COST_STRAIGHT) * dx.min(dz)
}

/// A* over the 8-neighbourhood. A diagonal step needs both orthogonal neighbours walkable (no corner cutting).
/// Deterministic: ties break on the lower cell index.
pub fn find_path(attr: &[u32], start: Cell, goal: Cell) -> Result<Path, PathError> {
    for c in [start, goal] {
        if !in_map(c) {
            return Err(PathError::OutOfMap(c));
        }
    }
    if !walkable(attr, start) {
        return Err(PathError::StartBlocked(start));
    }
    if !walkable(attr, goal) {
        return Err(PathError::GoalBlocked(goal));
    }
    let idx = |c: Cell| c.0 as usize * A_DIM + c.1 as usize;
    let from_idx = |i: usize| ((i / A_DIM) as i32, (i % A_DIM) as i32);
    let mut g = vec![u32::MAX; A_DIM * A_DIM];
    let mut parent = vec![u32::MAX; A_DIM * A_DIM];
    let mut closed = vec![false; A_DIM * A_DIM];
    let mut heap = BinaryHeap::new();
    g[idx(start)] = 0;
    heap.push(Reverse((octile(start, goal), idx(start))));
    let mut explored = 0usize;
    while let Some(Reverse((_, i))) = heap.pop() {
        if closed[i] {
            continue;
        }
        closed[i] = true;
        explored += 1;
        let c = from_idx(i);
        if c == goal {
            let mut cells = vec![c];
            let mut cur = i;
            while parent[cur] != u32::MAX {
                cur = parent[cur] as usize;
                cells.push(from_idx(cur));
            }
            cells.reverse();
            return Ok(Path { length: path_length(&cells), cells });
        }
        for (dx, dz) in DIRS {
            let n = (c.0 + dx, c.1 + dz);
            if !walkable(attr, n) {
                continue;
            }
            let diag = dx != 0 && dz != 0;
            if diag && !(walkable(attr, (c.0 + dx, c.1)) && walkable(attr, (c.0, c.1 + dz))) {
                continue;
            }
            let ng = g[i] + if diag { COST_DIAG } else { COST_STRAIGHT };
            let ni = idx(n);
            if ng < g[ni] {
                g[ni] = ng;
                parent[ni] = i as u32;
                heap.push(Reverse((ng + octile(n, goal), ni)));
            }
        }
    }
    Err(PathError::NoRoute { explored })
}

pub fn path_length(cells: &[Cell]) -> f32 {
    cells.windows(2).map(|w| if w[0].0 != w[1].0 && w[0].1 != w[1].1 { CELL * std::f32::consts::SQRT_2 } else { CELL }).sum()
}

/// Waypoints for walking `path`: the centres of all cells after the start, the last one replaced by `goal_pos`
/// (the clicked point, already inside the goal cell). A path of one cell yields just `goal_pos`.
pub fn waypoints(path: &Path, goal_pos: [f32; 2]) -> Vec<[f32; 2]> {
    let mut w: Vec<[f32; 2]> = path.cells.iter().skip(1).map(|c| cell_centre(*c)).collect();
    match w.last_mut() {
        Some(l) => *l = goal_pos,
        None => w.push(goal_pos),
    }
    w
}

/// Collision footprint: the square `pos +- radius` must lie on walkable cells only (touching a border does not count).
pub fn can_stand(attr: &[u32], pos: [f32; 2], radius: f32) -> bool {
    let r = radius.max(0.0);
    let eps = 1e-3;
    let (x0, z0) = ((pos[0] - r) / CELL, (pos[1] - r) / CELL);
    let (x1, z1) = (((pos[0] + r - eps) / CELL).max(x0), ((pos[1] + r - eps) / CELL).max(z0));
    for cx in x0.floor() as i32..=x1.floor() as i32 {
        for cz in z0.floor() as i32..=z1.floor() as i32 {
            if !walkable(attr, (cx, cz)) {
                return false;
            }
        }
    }
    true
}

/// Clamps `p` into `cell` shrunk by `radius`, so a marker sent to that cell can stand there.
pub fn clamp_in_cell(p: [f32; 2], cell: Cell, radius: f32) -> [f32; 2] {
    let r = radius.clamp(0.0, CELL / 2.0 - 1.0);
    let lo = [cell.0 as f32 * CELL + r, cell.1 as f32 * CELL + r];
    [p[0].clamp(lo[0], lo[0] + CELL - 2.0 * r), p[1].clamp(lo[1], lo[1] + CELL - 2.0 * r)]
}

/// Moves from `p` towards `to` as far as the footprint allows (bisection on the segment).
fn advance(attr: &[u32], p: [f32; 2], to: [f32; 2], radius: f32) -> [f32; 2] {
    if can_stand(attr, to, radius) {
        return to;
    }
    if !can_stand(attr, p, radius) {
        return p;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..10 {
        let m = (lo + hi) / 2.0;
        if can_stand(attr, [p[0] + (to[0] - p[0]) * m, p[1] + (to[1] - p[1]) * m], radius) {
            lo = m;
        } else {
            hi = m;
        }
    }
    [p[0] + (to[0] - p[0]) * lo, p[1] + (to[1] - p[1]) * lo]
}

/// Moves `pos` by `dir * dist` (`dir` need not be normalised; zero = stay). The distance is cut into short substeps; each
/// substep goes as far as the footprint allows, then slides along X and Z separately, so the marker stops flush at walls,
/// slides along them and never ends on a blocked footprint. The result depends on the distance only, not on how it is
/// split into frames (up to substep rounding).
pub fn step(attr: &[u32], pos: [f32; 2], dir: [f32; 2], dist: f32, radius: f32) -> [f32; 2] {
    let l = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
    if l < 1e-6 || dist <= 0.0 {
        return pos;
    }
    let d = [dir[0] / l, dir[1] / l];
    let n = (dist / SUBSTEP).ceil().max(1.0) as u32;
    let sub = dist / n as f32;
    let mut p = pos;
    for _ in 0..n {
        let full = [p[0] + d[0] * sub, p[1] + d[1] * sub];
        let q = advance(attr, p, full, radius);
        p = if q == full {
            q
        } else {
            // blocked: slide, X then Z
            let q = advance(attr, q, [full[0], q[1]], radius);
            advance(attr, q, [q[0], full[1]], radius)
        };
    }
    p
}

/// Result of `follow`.
#[derive(Debug, PartialEq)]
pub enum Follow {
    Moving,
    Arrived,
    /// A waypoint became unreachable (the map changed); the caller drops the path.
    Blocked,
}

/// Walks `dist` units along `wps` (consumed from the front), carrying leftover distance over waypoint corners so the
/// speed does not depend on the frame time. Every substep is checked against the grid.
pub fn follow(attr: &[u32], pos: &mut [f32; 2], wps: &mut Vec<[f32; 2]>, dist: f32, radius: f32) -> Follow {
    let mut left = dist.max(0.0);
    while let Some(&t) = wps.first() {
        let (dx, dz) = (t[0] - pos[0], t[1] - pos[1]);
        let l = (dx * dx + dz * dz).sqrt();
        if l <= left + STRIDE_TOL {
            if !can_stand(attr, t, radius) {
                return Follow::Blocked;
            }
            *pos = t;
            left -= l;
            wps.remove(0);
            continue;
        }
        let np = step(attr, *pos, [dx, dz], left, radius);
        let moved = (np[0] - pos[0]).hypot(np[1] - pos[1]);
        *pos = np;
        // slid less than asked: something blocks the way
        return if moved + STRIDE_TOL < left { Follow::Blocked } else { Follow::Moving };
    }
    Follow::Arrived
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Vec<u32> {
        vec![0; A_DIM * A_DIM]
    }
    fn block(a: &mut [u32], c: Cell) {
        a[c.0 as usize * A_DIM + c.1 as usize] |= ATTR_BLOCKED;
    }
    fn diagonal_steps(p: &Path) -> usize {
        p.cells.windows(2).filter(|w| w[0].0 != w[1].0 && w[0].1 != w[1].1).count()
    }

    #[test]
    fn straight_and_diagonal_lengths() {
        let a = open();
        let p = find_path(&a, (10, 10), (20, 10)).unwrap();
        assert_eq!(p.cells.len(), 11);
        assert!((p.length - 1000.0).abs() < 1e-3);
        let d = find_path(&a, (10, 10), (15, 15)).unwrap();
        assert_eq!(diagonal_steps(&d), 5);
        assert!((d.length - 5.0 * CELL * std::f32::consts::SQRT_2).abs() < 1e-2);
        let same = find_path(&a, (5, 5), (5, 5)).unwrap();
        assert_eq!(same.cells, vec![(5, 5)]);
        assert_eq!(same.length, 0.0);
    }

    #[test]
    fn diagonal_never_cuts_a_blocked_corner() {
        // wall of two cells that touch only at a corner: (11,10) and (10,11); stepping (10,10)->(11,11) would squeeze through
        let mut a = open();
        block(&mut a, (11, 10));
        block(&mut a, (10, 11));
        let p = find_path(&a, (10, 10), (11, 11)).unwrap();
        assert!(p.cells.len() > 2, "{:?}", p.cells);
        for w in p.cells.windows(2) {
            if w[0].0 != w[1].0 && w[0].1 != w[1].1 {
                assert!(walkable(&a, (w[1].0, w[0].1)) && walkable(&a, (w[0].0, w[1].1)), "cut a corner at {:?}", w);
            }
            assert!(walkable(&a, w[1]));
        }
        // one blocked neighbour is enough to forbid the diagonal
        let mut b = open();
        block(&mut b, (11, 10));
        let q = find_path(&b, (10, 10), (11, 11)).unwrap();
        assert_eq!(q.cells, vec![(10, 10), (10, 11), (11, 11)]);
    }

    #[test]
    fn unreachable_blocked_and_outside() {
        let mut a = open();
        // closed ring around (50,50)
        for x in 48..=52 {
            for z in 48..=52 {
                if (x - 50i32).abs() == 2 || (z - 50i32).abs() == 2 {
                    block(&mut a, (x, z));
                }
            }
        }
        assert_eq!(find_path(&a, (50, 50), (10, 10)), Err(PathError::NoRoute { explored: 9 }));
        assert_eq!(find_path(&a, (10, 10), (50, 50)), Err(PathError::NoRoute { explored: 256 * 256 - 25 }));
        assert_eq!(find_path(&a, (48, 48), (10, 10)), Err(PathError::StartBlocked((48, 48))));
        assert_eq!(find_path(&a, (10, 10), (48, 48)), Err(PathError::GoalBlocked((48, 48))));
        assert_eq!(find_path(&a, (-1, 0), (10, 10)), Err(PathError::OutOfMap((-1, 0))));
        assert_eq!(find_path(&a, (10, 10), (256, 3)), Err(PathError::OutOfMap((256, 3))));
    }

    #[test]
    fn map_edge_is_a_wall() {
        let a = open();
        let p = find_path(&a, (0, 0), (255, 255)).unwrap();
        assert!(p.cells.iter().all(|c| in_map(*c)));
        assert_eq!(p.cells.len(), 256);
        assert!(!walkable(&a, (-1, 5)) && !walkable(&a, (5, 256)));
        // standing on the edge cell with a radius sticks out of the map
        assert!(!can_stand(&a, [10.0, 500.0], 25.0));
        assert!(can_stand(&a, [50.0, 500.0], 25.0));
        let p = step(&a, [60.0, 500.0], [-1.0, 0.0], 1000.0, 25.0);
        assert!((p[0] - 25.0).abs() < 1e-3 && (p[1] - 500.0).abs() < 1e-3, "{p:?}");
    }

    #[test]
    fn path_goes_around_a_wall() {
        let mut a = open();
        for z in 0..200 {
            block(&mut a, (30, z));
        }
        let p = find_path(&a, (20, 50), (40, 50)).unwrap();
        assert!(p.cells.iter().all(|c| walkable(&a, *c)));
        assert!(p.cells.iter().any(|c| c.1 >= 200), "must pass the end of the wall");
    }

    #[test]
    fn movement_stops_at_walls_and_slides() {
        let mut a = open();
        for z in 0..256 {
            block(&mut a, (30, z));
        }
        let r = 25.0;
        let p = step(&a, [2500.0, 1000.0], [1.0, 0.0], 5000.0, r);
        assert!((p[0] - (3000.0 - r)).abs() < 1e-2, "{p:?}");
        // diagonal into the wall: x is stopped, z keeps sliding
        let p = step(&a, [2500.0, 1000.0], [1.0, 1.0], 1000.0, r);
        assert!((p[0] - (3000.0 - r)).abs() < 1e-2 && p[1] > 1300.0, "{p:?}");
        assert!(can_stand(&a, p, r));
    }

    #[test]
    fn a_fast_frame_cannot_jump_a_one_cell_wall() {
        let mut a = open();
        for z in 0..256 {
            block(&mut a, (30, z));
        }
        let p = step(&a, [2900.0, 1000.0], [1.0, 0.0], 100000.0, 25.0);
        assert!(p[0] < 3000.0, "{p:?}");
    }

    #[test]
    fn speed_does_not_depend_on_the_frame_time() {
        let mut a = open();
        // an obstacle so the slide logic takes part
        block(&mut a, (40, 20));
        block(&mut a, (40, 21));
        let (speed, r) = (450.0f32, 25.0);
        let run = |dt: f32| {
            let mut p = [3000.0, 2050.0];
            let steps = (1.0 / dt).round() as u32;
            for _ in 0..steps {
                p = step(&a, p, [1.0, 0.3], speed * dt, r);
            }
            p
        };
        let (slow, fast) = (run(1.0), run(1.0 / 120.0));
        assert!((slow[0] - fast[0]).abs() < 1.0 && (slow[1] - fast[1]).abs() < 1.0, "{slow:?} vs {fast:?}");
        assert!(((fast[0] - 3000.0).powi(2) + (fast[1] - 2050.0).powi(2)).sqrt() < speed + 1.0);
        // open field: exact distance covered
        let q = step(&a, [500.0, 500.0], [3.0, 4.0], 250.0, r);
        assert!((q[0] - 650.0).abs() < 1e-2 && (q[1] - 700.0).abs() < 1e-2, "{q:?}");
    }

    #[test]
    fn following_a_path_is_frame_rate_independent_and_arrives() {
        let mut a = open();
        for z in 0..100 {
            block(&mut a, (30, z));
        }
        let path = find_path(&a, (20, 50), (40, 50)).unwrap();
        let goal = clamp_in_cell(cell_centre((40, 50)), (40, 50), 25.0);
        let walk = |dt: f32| {
            let mut pos = cell_centre((20, 50));
            let mut w = waypoints(&path, goal);
            let mut t = 0.0f32;
            loop {
                match follow(&a, &mut pos, &mut w, 450.0 * dt, 25.0) {
                    Follow::Arrived => return (pos, t),
                    Follow::Blocked => panic!("blocked at {pos:?}"),
                    Follow::Moving => t += dt,
                }
                assert!(t < 60.0);
            }
        };
        let ((p1, t1), (p2, t2)) = (walk(0.5), walk(1.0 / 90.0));
        assert_eq!(p1, goal);
        assert_eq!(p2, goal);
        // the polyline is path.length long (goal point = centre here): the time must match it at any frame rate
        assert!((t1 - t2).abs() < 0.5 + 1.0 / 90.0, "{t1} {t2}");
        assert!((t2 * 450.0 - path.length).abs() < 450.0 / 90.0 + 1.0, "{} vs {}", t2 * 450.0, path.length);
    }

    #[test]
    fn follow_reports_a_path_that_became_blocked() {
        let mut a = open();
        let path = find_path(&a, (10, 10), (20, 10)).unwrap();
        let mut pos = cell_centre((10, 10));
        let mut w = waypoints(&path, cell_centre((20, 10)));
        block(&mut a, (15, 10));
        let mut got = Follow::Moving;
        for _ in 0..200 {
            got = follow(&a, &mut pos, &mut w, 20.0, 25.0);
            if got != Follow::Moving {
                break;
            }
        }
        assert_eq!(got, Follow::Blocked);
        assert!(can_stand(&a, pos, 25.0));
    }

    #[test]
    fn clamp_keeps_the_footprint_inside_the_cell() {
        let a = open();
        for p in [[101.0, 101.0], [199.0, 199.0], [150.0, 150.0], [50.0, 400.0]] {
            let q = clamp_in_cell(p, (1, 1), 25.0);
            assert!((125.0..=175.0).contains(&q[0]) && (125.0..=175.0).contains(&q[1]), "{q:?}");
            assert!(can_stand(&a, q, 25.0));
        }
    }
}
