pub(crate) type Point = [f64; 2];
pub(crate) fn cubic(start: Point, [left, right]: [Point; 2], end: Point) -> [Point; 25] {
    std::array::from_fn(|i| {
        let t = i as f64 / 24.0;
        let u = 1.0 - t;
        std::array::from_fn(|n| {
            u.powi(3) * start[n]
                + 3.0 * u.powi(2) * t * left[n]
                + 3.0 * u * t.powi(2) * right[n]
                + t.powi(3) * end[n]
        })
    })
}

fn edges(poly: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    poly.iter()
        .copied()
        .zip(poly.iter().copied().cycle().skip(1))
}

pub(crate) fn ellipse_collision(polygon: &[Point], center: Point, radius: Point) -> bool {
    let polygon: Vec<_> = polygon
        .iter()
        .map(|p| {
            [
                (p[0] - center[0]) / radius[0],
                (p[1] - center[1]) / radius[1],
            ]
        })
        .collect();
    contains(&polygon, [0.0, 0.0])
        || edges(&polygon).any(|(a, b)| {
            let d = [b[0] - a[0], b[1] - a[1]];
            let n = d[0] * d[0] + d[1] * d[1];
            let t = if n == 0.0 {
                0.0
            } else {
                (-(a[0] * d[0] + a[1] * d[1]) / n).clamp(0.0, 1.0)
            };
            (a[0] + t * d[0]).powi(2) + (a[1] + t * d[1]).powi(2) <= 1.0
        })
}

fn orientation(a: Point, b: Point, p: Point) -> i32 {
    let val = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let scale = a
        .into_iter()
        .chain(b)
        .chain(p)
        .map(f64::abs)
        .fold(1.0, f64::max);
    let limit = 1e-9 * scale * (b[0] - a[0]).hypot(b[1] - a[1]).max(1.0);
    if val > limit {
        1
    } else if val < -limit {
        -1
    } else {
        0
    }
}

fn on_segment(a: Point, b: Point, p: Point) -> bool {
    let scale = a
        .into_iter()
        .chain(b)
        .chain(p)
        .map(f64::abs)
        .fold(1.0, f64::max)
        * 1e-9;
    orientation(a, b, p) == 0
        && (0..2).all(|i| (a[i].min(b[i]) - scale..=a[i].max(b[i]) + scale).contains(&p[i]))
}

fn contains(poly: &[Point], p: Point) -> bool {
    let mut inside = false;
    for (a, b) in edges(poly) {
        if on_segment(a, b, p) {
            return true;
        }
        if (a[1] > p[1]) != (b[1] > p[1])
            && a[0] + (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) > p[0]
        {
            inside = !inside;
        }
    }
    inside
}

pub(crate) fn polygon_collision(poly: &[Point], other: &[Point]) -> bool {
    edges(poly).any(|(a, b)| {
        edges(other).any(|(c, d)| {
            (orientation(a, b, c) * orientation(a, b, d) < 0
                && orientation(c, d, a) * orientation(c, d, b) < 0)
                || on_segment(a, b, c)
                || on_segment(a, b, d)
                || on_segment(c, d, a)
                || on_segment(c, d, b)
        })
    }) || contains(poly, other[0])
        || contains(other, poly[0])
}
