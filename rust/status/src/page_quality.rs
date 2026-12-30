use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;

use serde_json::{Value, json};

use crate::error::{Error, Result, contract};
use crate::manifest;
use crate::project_fs::{self, LockedProject};
use crate::recovery::{Change, publish};
use crate::validation::page_quality::{equal as json_equal, tail_evidence};
use crate::validation::panels::{self, check_categories};
use crate::validation::planning::valid_timestamp;
use crate::validation::{artifact, bytes_hash, items, keys, number_equal, read_value, storyboard};

pub(crate) const CURRENT_PAGE_QA_SCHEMA_VERSION: &str = "2.1";
const LAYOUT_VERSION: &str = "1";
const MAX_ARTIFACT: u64 = 128 * 1024 * 1024;
const MAX_JSON: usize = contract::MAX_JSON_BYTES;

pub(crate) const PAGE_CHECK_IDS: &[&str] = &[
    "clipped-text",
    "text-overlap",
    "face-action-obstruction",
    "bubble-tail-direction",
    "reading-order",
    "accidental-text-watermark",
    "layout-border-integrity",
    "balloon-subject-obstruction",
    "bubble-tail-geometry",
    "balloon-crowding",
];

pub(crate) const DETERMINISTIC_PAGE_CHECK_IDS: &[&str] = &[
    "clipped-text",
    "text-overlap",
    "reading-order",
    "layout-border-integrity",
    "balloon-subject-obstruction",
    "bubble-tail-geometry",
    "balloon-crowding",
];

pub(crate) const SUBJECTIVE_PAGE_CHECK_IDS: &[&str] = &[
    "face-action-obstruction",
    "bubble-tail-direction",
    "accidental-text-watermark",
];

const PAGE_QA_2_0_CHECK_IDS: &[&str] = &[
    "clipped-text",
    "text-overlap",
    "face-action-obstruction",
    "bubble-tail-direction",
    "reading-order",
    "accidental-text-watermark",
    "layout-border-integrity",
];

const PAGE_RECORD_FIELDS: &[&str] = &[
    "bindings",
    "checks",
    "decision",
    "kind",
    "review",
    "schema_version",
    "subject_id",
    "unresolved_warnings",
];

const PAGE_REVIEW_FIELDS: &[&str] = &["method", "reviewer", "reviewed_at"];

const PAGE_BINDING_FIELDS: &[&str] = &[
    "composition_cache_path",
    "composition_cache_sha256",
    "layout_name",
    "layout_version",
    "lettering_sha256s",
    "normalization_sha256s",
    "page_height",
    "page_path",
    "page_sha256",
    "page_width",
    "storyboard_path",
    "storyboard_sha256",
];

const SUBJECT_KEEPOUT_MINIMUM: f64 = 8.0;
const SUBJECT_KEEPOUT_MAXIMUM: f64 = 24.0;
const SUBJECT_KEEPOUT_RATIO: f64 = 0.025;
const BALLOON_COVERAGE_WARNING_RATIO: f64 = 0.30;
const BALLOON_SEPARATION_MINIMUM: f64 = 8.0;
const BALLOON_SEPARATION_RATIO: f64 = 0.02;
const TAIL_ALIGNMENT_MINIMUM: f64 = 0.999;
const TAIL_SOURCE_GAP_TOLERANCE: f64 = 1.0;
const TAIL_ATTACHMENT_TOLERANCE: f64 = 0.5;

type Rect = [i64; 4];
type Point = [f64; 2];

struct PageContext {
    storyboard_sha256: String,
    panels: Vec<Value>,
    rectangles: Vec<Rect>,
    declared_layout: String,
    matched_layout: String,
    page_relative: String,
    page_sha256: String,
    page_width: u32,
    page_height: u32,
    cache_relative: &'static str,
    cache_sha256: String,
    lettering: Vec<(String, String, Value)>,
    clean_sizes: Vec<(i64, i64)>,
    normalization: Vec<(String, String)>,
}

fn page_id(page_number: usize) -> Result<String> {
    if page_number < 1 {
        return Err(Error::invalid("page number must be a positive integer"));
    }
    Ok(format!("page-{page_number:03}"))
}

fn read_bytes_and_digest(root: &File, relative: &str, max_bytes: u64) -> Result<(Vec<u8>, String)> {
    let (dir, name) = artifact(root, relative)?
        .ok_or_else(|| Error::invalid(format!("required page artifact is missing: {relative}")))?;
    let file = project_fs::open_file(&dir, &name, false, false)?;
    if file.metadata()?.len() > max_bytes {
        return Err(Error::limit(format!(
            "the file size limit of {max_bytes} bytes"
        )));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(Error::limit(format!(
            "the file size limit of {max_bytes} bytes"
        )));
    }
    let digest = bytes_hash(&bytes);
    Ok((bytes, digest))
}

fn read_json_and_digest(root: &File, relative: &str) -> Result<(Value, String)> {
    let (bytes, digest) = read_bytes_and_digest(root, relative, MAX_JSON as u64)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::invalid(format!("artifact is not valid UTF-8: {relative}")))?;
    let value = manifest::parse_document(text, relative)?;
    if !value.is_object() {
        return Err(Error::invalid(format!(
            "expected a JSON object: {relative}"
        )));
    }
    Ok((value, digest))
}

fn rect_tuple(panel: &Value) -> Result<Rect> {
    let rect = panel
        .get("rect")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::invalid("storyboard panel rectangle is missing"))?;
    let mut values = [0i64; 4];
    for (slot, key) in values.iter_mut().zip(["x", "y", "width", "height"]) {
        *slot = rect
            .get(key)
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::invalid("storyboard panel rectangle must contain integers"))?;
    }
    Ok(values)
}

fn page_context(root: &File, page_number: usize) -> Result<PageContext> {
    let (board, storyboard_sha256) = read_json_and_digest(root, "plan/storyboard.json")?;
    let pages = board["pages"]
        .as_array()
        .ok_or_else(|| Error::invalid("storyboard pages must be an array"))?;
    let matching: Vec<&Value> = pages
        .iter()
        .filter(|page| page.is_object() && number_equal(&page["number"], page_number))
        .collect();
    if matching.len() != 1 {
        return Err(Error::invalid(format!(
            "storyboard page {page_number} was not found exactly once"
        )));
    }
    let page = matching[0];
    let panels = page["panels"]
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or_else(|| Error::invalid("storyboard page panels must be a non-empty array"))?
        .clone();
    if !panels.iter().all(Value::is_object) {
        return Err(Error::invalid("storyboard page contains an invalid panel"));
    }
    let rectangles: Vec<Rect> = panels.iter().map(rect_tuple).collect::<Result<_>>()?;
    let matched_layout = storyboard::match_layout(&panels)
        .ok_or_else(|| Error::invalid("storyboard layout rectangles are invalid or overlapping"))?
        .to_owned();
    let declared_layout = page["layout"]
        .as_str()
        .filter(|name| !name.is_empty())
        .map_or_else(|| matched_layout.clone(), str::to_owned);

    let pid = page_id(page_number)?;
    let page_relative = format!("pages/{pid}.png");
    let (page_bytes, page_sha256) = read_bytes_and_digest(root, &page_relative, MAX_ARTIFACT)?;
    let info = panels::decode_bytes(&page_bytes)
        .map_err(|_| Error::invalid("page image is unreadable or exceeds the decode limit"))?;
    let cache_relative = "cache/composition.json";
    let (_, cache_sha256) = read_bytes_and_digest(root, cache_relative, MAX_ARTIFACT)?;

    let mut lettering = Vec::with_capacity(panels.len());
    let mut clean_sizes = Vec::with_capacity(panels.len());
    let mut normalization = Vec::with_capacity(panels.len());
    for panel in &panels {
        let panel_id = panel["id"]
            .as_str()
            .ok_or_else(|| Error::invalid("storyboard panel ID is invalid"))?;
        let letter_rel = format!("panels/{panel_id}/lettering.json");
        let (geometry, letter_digest) = read_json_and_digest(root, &letter_rel).map_err(|_| {
            Error::invalid(format!(
                "lettering geometry is missing or invalid for panel {panel_id}"
            ))
        })?;
        lettering.push((panel_id.to_owned(), letter_digest, geometry));

        let norm_rel = format!("panels/{panel_id}/normalization.json");
        let (norm_doc, norm_digest) = read_json_and_digest(root, &norm_rel).map_err(|_| {
            Error::invalid(format!(
                "normalization record is missing for panel {panel_id}"
            ))
        })?;
        let size = norm_doc["clean"]["size"]
            .as_array()
            .filter(|items| items.len() == 2)
            .and_then(|items| {
                let w = items[0].as_i64().filter(|&v| v >= 1)?;
                let h = items[1].as_i64().filter(|&v| v >= 1)?;
                Some((w, h))
            })
            .ok_or_else(|| {
                Error::invalid(format!(
                    "normalization record is invalid for panel {panel_id}"
                ))
            })?;
        clean_sizes.push(size);
        normalization.push((panel_id.to_owned(), norm_digest));
    }

    Ok(PageContext {
        storyboard_sha256,
        panels,
        rectangles,
        declared_layout,
        matched_layout,
        page_relative,
        page_sha256,
        page_width: info.width,
        page_height: info.height,
        cache_relative,
        cache_sha256,
        lettering,
        clean_sizes,
        normalization,
    })
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round_ties_even() / 10_000.0
}

fn is_geometry_point(value: &Value) -> Option<Point> {
    let items = value.as_array()?;
    if items.len() != 2 {
        return None;
    }
    let x = items[0].as_f64().filter(|v| v.is_finite())?;
    let y = items[1].as_f64().filter(|v| v.is_finite())?;
    Some([x, y])
}

fn is_normalized_point(value: &Value) -> Option<Point> {
    let [x, y] = is_geometry_point(value)?;
    ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some([x, y])
}

fn rectangle_from_value(value: &Value) -> Option<Rect> {
    let obj = value.as_object()?;
    Some([
        obj.get("x")?.as_i64()?,
        obj.get("y")?.as_i64()?,
        obj.get("width")?.as_i64()?,
        obj.get("height")?.as_i64()?,
    ])
}

fn rectangle_overlap_area(a: Rect, b: Rect) -> i64 {
    let [ax, ay, aw, ah] = a;
    let [bx, by, bw, bh] = b;
    let width = (ax + aw).min(bx + bw) - ax.max(bx);
    let height = (ay + ah).min(by + bh) - ay.max(by);
    if width <= 0 || height <= 0 {
        0
    } else {
        width.saturating_mul(height)
    }
}

fn rectangle_separation(a: Rect, b: Rect) -> f64 {
    let [ax, ay, aw, ah] = a;
    let [bx, by, bw, bh] = b;
    let horizontal = (bx - (ax + aw)).max(ax - (bx + bw)).max(0) as f64;
    let vertical = (by - (ay + ah)).max(ay - (by + bh)).max(0) as f64;
    horizontal.hypot(vertical)
}

fn subject_keepout_radius(width: i64, height: i64) -> f64 {
    let shortest = (width as f64).min(height as f64);
    SUBJECT_KEEPOUT_MINIMUM.max(SUBJECT_KEEPOUT_MAXIMUM.min(shortest * SUBJECT_KEEPOUT_RATIO))
}

fn balloon_separation_minimum(width: i64, height: i64) -> f64 {
    let shortest = (width as f64).min(height as f64);
    BALLOON_SEPARATION_MINIMUM.max(shortest * BALLOON_SEPARATION_RATIO)
}

fn balloon_subject_clearance(rect: Rect, point: Point, ellipse: bool) -> f64 {
    let [x, y, width, height] = rect;
    let (x, y, width, height) = (x as f64, y as f64, width as f64, height as f64);
    let [px, py] = point;
    if !ellipse {
        let horizontal = (x - px).max(0.0).max(px - (x + width));
        let vertical = (y - py).max(0.0).max(py - (y + height));
        return horizontal.hypot(vertical);
    }
    let cx = x + width / 2.0;
    let cy = y + height / 2.0;
    let rx = (width / 2.0).max(0.5);
    let ry = (height / 2.0).max(0.5);
    let dx = px - cx;
    let dy = py - cy;
    let norm = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
    if norm <= 1.0 {
        0.0
    } else {
        dx.hypot(dy) * (1.0 - 1.0 / norm)
    }
}

fn balloon_outline_deviation(rect: Rect, point: Point) -> f64 {
    let [x, y, width, height] = rect;
    let (x, y, width, height) = (x as f64, y as f64, width as f64, height as f64);
    let [px, py] = point;
    let cx = x + width / 2.0;
    let cy = y + height / 2.0;
    let rx = (width / 2.0).max(0.5);
    let ry = (height / 2.0).max(0.5);
    let dx = px - cx;
    let dy = py - cy;
    let norm = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
    if norm == 0.0 {
        return rx.min(ry);
    }
    let distance = dx.hypot(dy);
    (distance - distance / norm).abs()
}

fn cubic_bezier_points(start: Point, c1: Point, c2: Point, end: Point) -> Vec<Point> {
    let mut points = Vec::with_capacity(25);
    for index in 0..25 {
        let t = index as f64 / 24.0;
        let inv = 1.0 - t;
        let inv2 = inv * inv;
        let inv3 = inv2 * inv;
        let t2 = t * t;
        let t3 = t2 * t;
        points.push([
            inv3 * start[0] + 3.0 * inv2 * t * c1[0] + 3.0 * inv * t2 * c2[0] + t3 * end[0],
            inv3 * start[1] + 3.0 * inv2 * t * c1[1] + 3.0 * inv * t2 * c2[1] + t3 * end[1],
        ]);
    }
    points
}

fn tail_polygon(tail: &Value) -> Option<Vec<Point>> {
    let obj = tail.as_object()?;
    let base = obj.get("base")?.as_array()?;
    let control = obj.get("control")?.as_array()?;
    if base.len() != 2 || control.len() != 2 {
        return None;
    }
    let b0 = is_geometry_point(&base[0])?;
    let b1 = is_geometry_point(&base[1])?;
    let tip = is_geometry_point(obj.get("tip")?)?;
    let s0 = control[0].as_array()?;
    let s1 = control[1].as_array()?;
    if s0.len() != 2 || s1.len() != 2 {
        return None;
    }
    let c00 = is_geometry_point(&s0[0])?;
    let c01 = is_geometry_point(&s0[1])?;
    let c10 = is_geometry_point(&s1[0])?;
    let c11 = is_geometry_point(&s1[1])?;
    let mut poly = cubic_bezier_points(b0, c00, c01, tip);
    let mut second = cubic_bezier_points(b1, c10, c11, tip);
    second.reverse();
    poly.extend(second);
    Some(poly)
}

fn polygon_contains_origin(polygon: &[Point]) -> bool {
    let mut inside = false;
    let mut prev = *polygon.last().expect("non-empty polygon");
    for &curr in polygon {
        if (prev[1] > 0.0) != (curr[1] > 0.0) {
            let crossing_x = prev[0] + (curr[0] - prev[0]) * (-prev[1] / (curr[1] - prev[1]));
            if 0.0 < crossing_x {
                inside = !inside;
            }
        }
        prev = curr;
    }
    inside
}

fn segment_intersects_unit_circle(a: Point, b: Point) -> bool {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    let frac = if len_sq == 0.0 {
        0.0
    } else {
        (-(a[0] * dx + a[1] * dy) / len_sq).clamp(0.0, 1.0)
    };
    let nx = a[0] + frac * dx;
    let ny = a[1] + frac * dy;
    nx * nx + ny * ny <= 1.0
}

fn polygon_intersects_ellipse(polygon: &[Point], rect: Rect) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let [x, y, width, height] = rect;
    if width <= 0 || height <= 0 {
        return false;
    }
    let cx = x as f64 + width as f64 / 2.0;
    let cy = y as f64 + height as f64 / 2.0;
    let rx = (width as f64 / 2.0).max(0.5);
    let ry = (height as f64 / 2.0).max(0.5);
    let normalized: Vec<Point> = polygon
        .iter()
        .map(|&[px, py]| [(px - cx) / rx, (py - cy) / ry])
        .collect();
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    for &[px, py] in &normalized {
        min_x = min_x.min(px);
        max_x = max_x.max(px);
        min_y = min_y.min(py);
        max_y = max_y.max(py);
    }
    if max_x < -1.0 || min_x > 1.0 || max_y < -1.0 || min_y > 1.0 {
        return false;
    }
    if normalized.iter().any(|&[px, py]| px * px + py * py <= 1.0) {
        return true;
    }
    if polygon_contains_origin(&normalized) {
        return true;
    }
    let n = normalized.len();
    for i in 0..n {
        if segment_intersects_unit_circle(normalized[i], normalized[(i + 1) % n]) {
            return true;
        }
    }
    false
}

fn tail_intersects_ellipse(tail: &Value, rect: Rect) -> bool {
    tail_polygon(tail).is_some_and(|poly| polygon_intersects_ellipse(&poly, rect))
}

fn orientation(a: Point, b: Point, c: Point) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn orientation_sign(a: Point, b: Point, c: Point) -> i8 {
    let val = orientation(a, b, c);
    let scale = 1.0_f64
        .max(a[0].abs())
        .max(a[1].abs())
        .max(b[0].abs())
        .max(b[1].abs())
        .max(c[0].abs())
        .max(c[1].abs());
    let tol = 1e-9 * scale * 1.0_f64.max((b[0] - a[0]).hypot(b[1] - a[1]));
    if val > tol {
        1
    } else if val < -tol {
        -1
    } else {
        0
    }
}

fn point_on_segment(p: Point, start: Point, end: Point) -> bool {
    let tol = 1e-9
        * 1.0_f64
            .max(p[0].abs())
            .max(p[1].abs())
            .max(start[0].abs())
            .max(start[1].abs())
            .max(end[0].abs())
            .max(end[1].abs());
    orientation_sign(start, end, p) == 0
        && p[0] >= start[0].min(end[0]) - tol
        && p[0] <= start[0].max(end[0]) + tol
        && p[1] >= start[1].min(end[1]) - tol
        && p[1] <= start[1].max(end[1]) + tol
}

fn segments_intersect(a1: Point, a2: Point, b1: Point, b2: Point) -> bool {
    let o1 = orientation_sign(a1, a2, b1);
    let o2 = orientation_sign(a1, a2, b2);
    let o3 = orientation_sign(b1, b2, a1);
    let o4 = orientation_sign(b1, b2, a2);
    if i16::from(o1) * i16::from(o2) < 0 && i16::from(o3) * i16::from(o4) < 0 {
        return true;
    }
    (o1 == 0 && point_on_segment(b1, a1, a2))
        || (o2 == 0 && point_on_segment(b2, a1, a2))
        || (o3 == 0 && point_on_segment(a1, b1, b2))
        || (o4 == 0 && point_on_segment(a2, b1, b2))
}

fn polygon_contains_point(point: Point, polygon: &[Point]) -> bool {
    let mut inside = false;
    let mut prev = *polygon.last().expect("non-empty polygon");
    for &curr in polygon {
        if point_on_segment(point, prev, curr) {
            return true;
        }
        if (prev[1] > point[1]) != (curr[1] > point[1]) {
            let crossing_x =
                prev[0] + (curr[0] - prev[0]) * (point[1] - prev[1]) / (curr[1] - prev[1]);
            if crossing_x > point[0] {
                inside = !inside;
            }
        }
        prev = curr;
    }
    inside
}

fn polygons_intersect(first: &[Point], second: &[Point]) -> bool {
    if first.len() < 3 || second.len() < 3 {
        return false;
    }
    let bounds = |poly: &[Point]| -> (f64, f64, f64, f64) {
        let (mut l, mut r, mut t, mut b) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        for &[x, y] in poly {
            l = l.min(x);
            r = r.max(x);
            t = t.min(y);
            b = b.max(y);
        }
        (l, r, t, b)
    };
    let (fl, fr, ft, fb) = bounds(first);
    let (sl, sr, st, sb) = bounds(second);
    if fr < sl || sr < fl || fb < st || sb < ft {
        return false;
    }
    let n1 = first.len();
    let n2 = second.len();
    for i in 0..n1 {
        let a1 = first[i];
        let a2 = first[(i + 1) % n1];
        for j in 0..n2 {
            if segments_intersect(a1, a2, second[j], second[(j + 1) % n2]) {
                return true;
            }
        }
    }
    polygon_contains_point(first[0], second) || polygon_contains_point(second[0], first)
}

fn tail_intersects_tail(first: &Value, second: &Value) -> bool {
    match (tail_polygon(first), tail_polygon(second)) {
        (Some(p1), Some(p2)) => polygons_intersect(&p1, &p2),
        _ => false,
    }
}

fn tail_geometry_pass(tail: &Value, speaker_anchor: &Value, width: i64, height: i64) -> bool {
    let Some(anchor) = is_normalized_point(speaker_anchor) else {
        return false;
    };
    if !speaker_anchor.is_array() {
        return false;
    }
    let Some(attachment) = is_geometry_point(&tail["attachment"]) else {
        return false;
    };
    let Some(tip) = is_geometry_point(&tail["tip"]) else {
        return false;
    };
    let Some(gap) = tail["source_gap"]
        .as_f64()
        .filter(|v| v.is_finite() && *v > 0.0)
    else {
        return false;
    };
    let target = [
        (anchor[0] * width as f64).round_ties_even(),
        (anchor[1] * height as f64).round_ties_even(),
    ];
    let tail_x = tip[0] - attachment[0];
    let tail_y = tip[1] - attachment[1];
    let target_x = target[0] - attachment[0];
    let target_y = target[1] - attachment[1];
    let tail_len = tail_x.hypot(tail_y);
    let target_len = target_x.hypot(target_y);
    if tail_len <= 0.0 || target_len <= 0.0 || tail_len >= target_len {
        return false;
    }
    let alignment = (tail_x * target_x + tail_y * target_y) / (tail_len * target_len);
    if alignment < TAIL_ALIGNMENT_MINIMUM {
        return false;
    }
    if !(0.0..=width as f64).contains(&tip[0]) || !(0.0..=height as f64).contains(&tip[1]) {
        return false;
    }
    let observed_gap = (target[0] - tip[0]).hypot(target[1] - tip[1]);
    (observed_gap - gap).abs() <= TAIL_SOURCE_GAP_TOLERANCE
}

fn attached_to_balloon(attachment: &Value, rect_val: &Value) -> bool {
    let Some(pt) = is_geometry_point(attachment) else {
        return false;
    };
    let Some(rect) = rectangle_from_value(rect_val) else {
        return false;
    };
    let dev = balloon_outline_deviation(rect, pt);
    dev.is_finite() && dev <= TAIL_ATTACHMENT_TOLERANCE
}

fn attribution_is_complete(attribution: &Value) -> bool {
    let Some(obj) = attribution.as_object() else {
        return false;
    };
    let non_empty = |key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    };
    non_empty("authored_speaker")
        && non_empty("speaker")
        && matches!(
            obj.get("resolution").and_then(Value::as_str),
            Some("declared" | "inferred")
        )
        && obj
            .get("speaker_anchor")
            .and_then(is_geometry_point)
            .is_some()
}

fn protected_anchors(panel: &Value, width: i64, height: i64) -> Vec<(String, f64, f64)> {
    let mut anchors = Vec::new();
    for item in items(&panel["text"]) {
        if !item.is_object() || item["kind"] != "dialogue" {
            continue;
        }
        let Some([ax, ay]) = is_normalized_point(&item["speaker_anchor"]) else {
            continue;
        };
        let text_id = item["id"].as_str().unwrap_or("unknown").to_owned();
        anchors.push((
            text_id,
            (ax * width as f64).round_ties_even(),
            (ay * height as f64).round_ties_even(),
        ));
    }
    anchors
}

fn subject_obstruction_regions(
    panel_id: &str,
    anchors: &[(String, f64, f64)],
    boxes: &[(String, Rect, Option<String>)],
    width: i64,
    height: i64,
) -> Vec<Value> {
    if anchors.is_empty() {
        return Vec::new();
    }
    let required = subject_keepout_radius(width, height);
    let mut regions = Vec::new();
    for (item_id, rect, kind) in boxes {
        let ellipse = kind.as_deref() == Some("dialogue");
        for (text_id, ax, ay) in anchors {
            let clearance = balloon_subject_clearance(*rect, [*ax, *ay], ellipse);
            if clearance < required {
                regions.push(json!({
                    "clearance": round4(clearance),
                    "item_id": item_id,
                    "panel_id": panel_id,
                    "required_clearance": round4(required),
                    "subject_text_id": text_id,
                }));
            }
        }
    }
    regions
}

fn tail_geometry_regions(
    panel_id: &str,
    panel: &Value,
    placements: &BTreeMap<String, &Value>,
    width: i64,
    height: i64,
) -> Vec<Value> {
    let mut regions = Vec::new();
    for item in items(&panel["text"]) {
        if !item.is_object() || item["kind"] != "dialogue" {
            continue;
        }
        let text_id = item["id"].as_str();
        let placement = text_id.and_then(|id| placements.get(id).copied());
        let tail = placement.and_then(|p| p.get("tail"));
        let box_val = placement.and_then(|p| p.get("box"));
        let kind = placement.and_then(|p| p["kind"].as_str());
        let attribution = placement.and_then(|p| p.get("attribution"));
        let anchor = &item["speaker_anchor"];
        let reason = if !tail.is_some_and(Value::is_object) {
            "missing-tail"
        } else if !attribution.is_some_and(attribution_is_complete) {
            "missing-attribution"
        } else {
            let tail = tail.expect("tail object");
            let attribution = attribution.expect("complete attribution");
            if attribution["authored_speaker"] != item["speaker"]
                || attribution["speaker"] != item["speaker"]
            {
                "speaker-mismatch"
            } else if !json_equal(&tail["speaker_anchor"], anchor) {
                "speaker-anchor-mismatch"
            } else if tail["voice_source"] != item["voice_source"] {
                "voice-source-mismatch"
            } else if kind != Some("dialogue") {
                "placement-kind-mismatch"
            } else if is_normalized_point(anchor).is_none() {
                "speaker-anchor-out-of-range"
            } else if !box_val.is_some_and(|b| attached_to_balloon(&tail["attachment"], b)) {
                "detached-tail"
            } else if !tail_geometry_pass(tail, anchor, width, height) {
                "tail-does-not-point-at-speaker"
            } else if !json_equal(&attribution["speaker_anchor"], &tail["speaker_anchor"]) {
                "attribution-anchor-mismatch"
            } else {
                continue;
            }
        };
        regions.push(json!({
            "panel_id": panel_id,
            "reason": reason,
            "text_id": text_id.unwrap_or("unknown"),
        }));
    }
    regions
}

fn crowding_regions(
    panel_id: &str,
    boxes: &[(String, Rect, Option<String>)],
    width: i64,
    height: i64,
) -> Vec<Value> {
    let area = width.saturating_mul(height);
    if area <= 0 || boxes.is_empty() {
        return Vec::new();
    }
    let panel_rect = [0, 0, width, height];
    let covered: i64 = boxes
        .iter()
        .map(|(_, rect, _)| rectangle_overlap_area(*rect, panel_rect))
        .sum();
    let coverage = (covered as f64 / area as f64).min(1.0);
    let required_separation = balloon_separation_minimum(width, height);
    let mut tight = Vec::new();
    for (i, (item_id, rect, _)) in boxes.iter().enumerate() {
        for (other_id, other_rect, _) in &boxes[i + 1..] {
            let separation = rectangle_separation(*rect, *other_rect);
            if separation < required_separation {
                tight.push(json!({
                    "items": [item_id, other_id],
                    "separation": round4(separation),
                }));
            }
        }
    }
    if coverage <= BALLOON_COVERAGE_WARNING_RATIO && tight.is_empty() {
        return Vec::new();
    }
    vec![json!({
        "balloons": boxes.len(),
        "coverage_limit": BALLOON_COVERAGE_WARNING_RATIO,
        "coverage_ratio": round4(coverage),
        "panel_id": panel_id,
        "required_separation": round4(required_separation),
        "tight_pairs": tight,
    })]
}

fn crowding_check(regions: Vec<Value>) -> Value {
    if regions.is_empty() {
        return json!({
            "id": "balloon-crowding",
            "result": "pass",
            "severity": "info",
            "evidence": "Every panel keeps balloon coverage and balloon separation inside the comfortable reading budget.",
            "method": "deterministic-geometry-v1",
            "reviewer": "comic-sol",
            "regions": [],
        });
    }
    let panels = regions
        .iter()
        .map(|r| r["panel_id"].as_str().unwrap_or("unknown"))
        .collect::<Vec<_>>()
        .join(", ");
    let crowded = regions.iter().any(|r| {
        r["coverage_ratio"]
            .as_f64()
            .is_some_and(|ratio| ratio > BALLOON_COVERAGE_WARNING_RATIO)
    });
    let tight = regions
        .iter()
        .any(|r| r["tight_pairs"].as_array().is_some_and(|t| !t.is_empty()));
    let pct = (BALLOON_COVERAGE_WARNING_RATIO * 100.0).round() as u32;
    let observed = match (crowded, tight) {
        (true, true) => format!(
            "balloon coverage exceeds {pct}% of the panel and balloons sit closer than the readable separation"
        ),
        (true, false) => format!("balloon coverage exceeds {pct}% of the panel"),
        (false, _) => "two balloons sit closer than the readable separation".to_owned(),
    };
    json!({
        "id": "balloon-crowding",
        "result": "warning",
        "severity": "warning",
        "evidence": format!(
            "Crowded lettering in {} panel(s) ({panels}): {observed}. Shorten the dialogue, move a line to another panel, or re-anchor the balloons.",
            regions.len()
        ),
        "method": "deterministic-geometry-v1",
        "reviewer": "comic-sol",
        "regions": regions,
    })
}

fn deterministic_checks(context: &PageContext) -> Vec<Value> {
    let mut clipped_regions = Vec::new();
    let mut overlap_regions = Vec::new();
    let mut order_regions = Vec::new();
    let mut obstruction_regions = Vec::new();
    let mut tail_regions = Vec::new();
    let mut crowding_list = Vec::new();

    for (panel_idx, ((panel_id, _, geometry), panel)) in context
        .lettering
        .iter()
        .zip(context.panels.iter())
        .enumerate()
    {
        let items_slice = items(&geometry["items"]);
        let mut boxes: Vec<(String, Rect, Option<String>)> = Vec::new();
        let mut orders: Vec<i64> = Vec::new();
        let mut placements: BTreeMap<String, &Value> = BTreeMap::new();
        let (pw, ph) = context.clean_sizes[panel_idx];
        for item in items_slice {
            if !item.is_object() {
                continue;
            }
            let item_id = item["id"].as_str().unwrap_or("unknown").to_owned();
            if let Some(id) = item["id"].as_str() {
                placements.insert(id.to_owned(), item);
            }
            if let Some(order) = item["reading_order"].as_i64() {
                orders.push(order);
            }
            let Some(box_obj) = item.get("box").filter(|v| v.is_object()) else {
                clipped_regions.push(json!({
                    "panel_id": panel_id,
                    "item_id": item_id,
                    "reason": "missing-box",
                }));
                continue;
            };
            let Some(rect) = rectangle_from_value(box_obj) else {
                clipped_regions.push(json!({
                    "panel_id": panel_id,
                    "item_id": item_id,
                    "reason": "invalid-box",
                }));
                continue;
            };
            let [x, y, w, h] = rect;
            if x < 0 || y < 0 || w <= 0 || h <= 0 || x + w > pw || y + h > ph {
                clipped_regions.push(json!({
                    "panel_id": panel_id,
                    "item_id": item_id,
                    "box": box_obj,
                }));
                continue;
            }
            let kind = item["kind"].as_str().map(str::to_owned);
            for (prior_id, prior_rect, prior_kind) in &boxes {
                let shared = rectangle_overlap_area(rect, *prior_rect);
                let prior_tail = placements.get(prior_id).and_then(|p| p.get("tail"));
                let mut tail_hit = false;
                if kind.as_deref() == Some("dialogue") && prior_kind.as_deref() == Some("dialogue")
                {
                    if let Some(tail) = item.get("tail") {
                        if tail_intersects_ellipse(tail, *prior_rect) {
                            tail_hit = true;
                        }
                        if let Some(pt) = prior_tail
                            && (tail_intersects_ellipse(pt, rect) || tail_intersects_tail(tail, pt))
                        {
                            tail_hit = true;
                        }
                    } else if let Some(pt) = prior_tail
                        && tail_intersects_ellipse(pt, rect)
                    {
                        tail_hit = true;
                    }
                }
                if shared <= 0 && !tail_hit {
                    continue;
                }
                let smallest =
                    (w.saturating_mul(h)).min(prior_rect[2].saturating_mul(prior_rect[3]));
                let ratio = if smallest > 0 {
                    round4(shared as f64 / smallest as f64)
                } else {
                    1.0
                };
                overlap_regions.push(json!({
                    "items": [prior_id, item_id],
                    "overlap_area": shared,
                    "overlap_ratio": ratio,
                    "panel_id": panel_id,
                }));
            }
            boxes.push((item_id, rect, kind));
        }
        let expected_orders: Vec<i64> = (1..=items_slice.len() as i64).collect();
        if orders != expected_orders {
            order_regions.push(json!({
                "panel_id": panel_id,
                "observed": orders,
            }));
        }
        let anchors = protected_anchors(panel, pw, ph);
        let balloons: Vec<_> = boxes
            .iter()
            .filter(|(_, _, kind)| kind.as_deref() != Some("sfx"))
            .cloned()
            .collect();
        obstruction_regions.extend(subject_obstruction_regions(
            panel_id, &anchors, &balloons, pw, ph,
        ));
        tail_regions.extend(tail_geometry_regions(panel_id, panel, &placements, pw, ph));
        crowding_list.extend(crowding_regions(panel_id, &balloons, pw, ph));
    }

    let layout_regions = if context.declared_layout == context.matched_layout {
        Vec::new()
    } else {
        vec![json!({
            "layout": context.declared_layout,
            "matched_layout": context.matched_layout,
            "rectangles": context.rectangles,
        })]
    };

    let defs: [(&str, Vec<Value>, &str); 6] = [
        (
            "clipped-text",
            clipped_regions,
            "All lettering boxes remain inside their source panel bounds.",
        ),
        (
            "text-overlap",
            overlap_regions,
            "No lettering boxes overlap, and dialogue tails avoid other dialogue balloons and tails.",
        ),
        (
            "reading-order",
            order_regions,
            "Every panel uses a contiguous one-based lettering reading order.",
        ),
        (
            "layout-border-integrity",
            layout_regions,
            "Storyboard rectangles are contained, non-overlapping, and match the declared layout.",
        ),
        (
            "balloon-subject-obstruction",
            obstruction_regions,
            "Every balloon clears the protected speaker anchors authored in its panel.",
        ),
        (
            "bubble-tail-geometry",
            tail_regions,
            "Every dialogue tail attaches to its balloon and points at its authored speaker anchor inside the panel.",
        ),
    ];

    let mut checks = Vec::with_capacity(7);
    for (id, failures, pass_evidence) in defs {
        let evidence = if failures.is_empty() {
            pass_evidence.to_owned()
        } else {
            format!(
                "Deterministic geometry found {} failure region(s) for {id}.",
                failures.len()
            )
        };
        checks.push(json!({
            "id": id,
            "result": if failures.is_empty() { "pass" } else { "fail" },
            "severity": "error",
            "evidence": evidence,
            "method": "deterministic-geometry-v1",
            "reviewer": "comic-sol",
            "regions": failures,
        }));
    }
    checks.push(crowding_check(crowding_list));
    checks
}

fn page_bindings(context: &PageContext) -> Value {
    let lettering_sha256s: Vec<String> = context
        .lettering
        .iter()
        .map(|(panel_id, digest, _)| format!("{panel_id}:{digest}"))
        .collect();
    let normalization_sha256s: Vec<String> = context
        .normalization
        .iter()
        .map(|(panel_id, digest)| format!("{panel_id}:{digest}"))
        .collect();
    json!({
        "composition_cache_path": context.cache_relative,
        "composition_cache_sha256": context.cache_sha256,
        "layout_name": context.declared_layout,
        "layout_version": LAYOUT_VERSION,
        "lettering_sha256s": lettering_sha256s,
        "normalization_sha256s": normalization_sha256s,
        "page_height": context.page_height,
        "page_path": context.page_relative,
        "page_sha256": context.page_sha256,
        "page_width": context.page_width,
        "storyboard_path": "plan/storyboard.json",
        "storyboard_sha256": context.storyboard_sha256,
    })
}

fn compose_page_record(
    checks: Vec<Value>,
    bindings: Value,
    review: Value,
    subject_id: &str,
) -> Value {
    let has_failure = checks
        .iter()
        .any(|c| c["result"] == "fail" && c["severity"] == "error");
    let warnings: Vec<Value> = checks
        .iter()
        .filter(|c| c["result"] == "warning" || c["severity"] == "warning")
        .map(|c| c["evidence"].clone())
        .collect();
    let decision = if has_failure {
        "regenerate"
    } else if !warnings.is_empty() {
        "accept-warning"
    } else {
        "accept"
    };
    json!({
        "bindings": bindings,
        "checks": checks,
        "decision": decision,
        "kind": "page-qa",
        "review": review,
        "schema_version": CURRENT_PAGE_QA_SCHEMA_VERSION,
        "subject_id": subject_id,
        "unresolved_warnings": warnings,
    })
}

fn validate_subjective(checks: &[Value]) -> Result<Vec<Value>> {
    let arr = Value::Array(checks.to_vec());
    let categories = check_categories(&arr, SUBJECTIVE_PAGE_CHECK_IDS);
    if !categories.is_empty() {
        return Err(Error::invalid(
            categories.into_iter().collect::<Vec<_>>().join(", "),
        ));
    }
    Ok(checks.to_vec())
}

fn lettering_map(context: &PageContext) -> BTreeMap<String, Value> {
    context
        .lettering
        .iter()
        .map(|(panel_id, _, geometry)| (panel_id.clone(), geometry.clone()))
        .collect()
}

pub(crate) fn page_review_input_locked(root: &File, page_number: usize) -> Result<Value> {
    let pid = page_id(page_number)?;
    let context = page_context(root, page_number)?;
    let deterministic = deterministic_checks(&context);
    let bindings = page_bindings(&context);
    let lmap = lettering_map(&context);
    let mut dialogue_targets = Vec::new();
    for panel in &context.panels {
        let Some(panel_id) = panel["id"].as_str() else {
            continue;
        };
        let placements = lmap
            .get(panel_id)
            .and_then(|v| v["items"].as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for item in items(&panel["text"]) {
            if item["kind"] != "dialogue" {
                continue;
            }
            let Some(text_id) = item["id"].as_str() else {
                continue;
            };
            let tip = placements
                .iter()
                .rev()
                .find(|p| p["id"] == text_id)
                .map(|p| p["tail"]["tip"].clone())
                .unwrap_or(Value::Null);
            dialogue_targets.push(json!({
                "panel_id": panel_id,
                "text_id": text_id,
                "speaker": item["speaker"],
                "voice_source": item["voice_source"],
                "speaker_anchor": item["speaker_anchor"],
                "tip": tip,
            }));
        }
    }
    let qa_path = format!("qa/pages/{pid}.json");
    let existing = read_value(root, &qa_path)?;
    Ok(json!({
        "page_number": page_number,
        "subject_id": pid,
        "page_path": context.page_relative,
        "bindings": bindings,
        "deterministic_checks": deterministic,
        "deterministic_check_ids": DETERMINISTIC_PAGE_CHECK_IDS,
        "subjective_check_ids": SUBJECTIVE_PAGE_CHECK_IDS,
        "dialogue_targets": dialogue_targets,
        "existing_record": existing,
    }))
}

pub(crate) fn build_page_quality_record_locked(
    root: &File,
    page_number: usize,
    visual_checks: &[Value],
    reviewer: &str,
    reviewed_at: &str,
) -> Result<Value> {
    let pid = page_id(page_number)?;
    let context = page_context(root, page_number)?;
    let deterministic = deterministic_checks(&context);
    let subjective = validate_subjective(visual_checks)?;
    let lmap = lettering_map(&context);
    tail_evidence(&subjective, &context.panels, &lmap)
        .map_err(|detail| Error::invalid(format!("bubble-tail-evidence-mismatch: {detail}")))?;
    if reviewer.trim().is_empty() {
        return Err(Error::invalid("reviewer must be non-empty"));
    }
    if !valid_timestamp(&Value::String(reviewed_at.to_owned())) {
        return Err(Error::invalid(
            "reviewed_at must be an ISO 8601 UTC timestamp",
        ));
    }
    let mut by_id = BTreeMap::new();
    for check in deterministic.into_iter().chain(subjective) {
        if let Some(id) = check["id"].as_str() {
            by_id.insert(id.to_owned(), check);
        }
    }
    let ordered: Vec<Value> = PAGE_CHECK_IDS
        .iter()
        .filter_map(|id| by_id.remove(*id))
        .collect();
    let check_arr = Value::Array(ordered.clone());
    let all_issues = check_categories(&check_arr, PAGE_CHECK_IDS);
    if !all_issues.is_empty() {
        return Err(Error::invalid(
            all_issues.into_iter().collect::<Vec<_>>().join(", "),
        ));
    }
    let review = json!({
        "method": "deterministic-plus-bounded-visual-review",
        "reviewed_at": reviewed_at,
        "reviewer": reviewer,
    });
    Ok(compose_page_record(
        ordered,
        page_bindings(&context),
        review,
        &pid,
    ))
}

pub(crate) fn publish_page_quality_record_locked(
    locked: &LockedProject,
    page_number: usize,
    visual_checks: &[Value],
    reviewer: &str,
    reviewed_at: &str,
) -> Result<(String, Value)> {
    let record = build_page_quality_record_locked(
        locked.root(),
        page_number,
        visual_checks,
        reviewer,
        reviewed_at,
    )?;
    let relative = format!("qa/pages/{}.json", page_id(page_number)?);
    publish(
        locked,
        "page-quality-publish",
        vec![Change::Replace(
            relative.clone(),
            manifest::canonical(&record),
        )],
    )?;
    Ok((relative, record))
}

fn carried_reviewer_checks(record: &Value) -> Result<Vec<Value>> {
    let checks = record["checks"]
        .as_array()
        .ok_or_else(|| Error::invalid("page QA checks must be an array"))?;
    let mut carried = BTreeMap::new();
    let mut present_count = 0usize;
    for check in checks {
        if let Some(id) = check.get("id").and_then(Value::as_str)
            && SUBJECTIVE_PAGE_CHECK_IDS.contains(&id)
        {
            present_count += 1;
            carried.insert(id, check.clone());
        }
    }
    if carried.len() != present_count {
        return Err(Error::invalid("page QA record repeats a reviewer check"));
    }
    let missing: Vec<&str> = SUBJECTIVE_PAGE_CHECK_IDS
        .iter()
        .copied()
        .filter(|id| !carried.contains_key(id))
        .collect();
    if !missing.is_empty() {
        return Err(Error::invalid(format!(
            "page QA record is missing reviewer checks: {}",
            missing.join(", ")
        )));
    }
    let ordered: Vec<Value> = SUBJECTIVE_PAGE_CHECK_IDS
        .iter()
        .map(|id| carried.remove(id).expect("checked subjective"))
        .collect();
    validate_subjective(&ordered)
}

fn require_publishable(context: &PageContext, record: &Value) -> Result<()> {
    if !keys(record, PAGE_RECORD_FIELDS) {
        return Err(Error::invalid("migrated page QA record fields are invalid"));
    }
    if !keys(&record["bindings"], PAGE_BINDING_FIELDS) {
        return Err(Error::invalid("migrated page QA bindings are invalid"));
    }
    let review = &record["review"];
    if !keys(review, PAGE_REVIEW_FIELDS)
        || review["method"] != "deterministic-plus-bounded-visual-review"
        || review["reviewer"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
        || !valid_timestamp(&review["reviewed_at"])
    {
        return Err(Error::invalid("migrated page QA review is invalid"));
    }
    let cats = check_categories(&record["checks"], PAGE_CHECK_IDS);
    if !cats.is_empty() {
        return Err(Error::invalid(
            cats.into_iter().collect::<Vec<_>>().join(", "),
        ));
    }
    let lmap = lettering_map(context);
    tail_evidence(items(&record["checks"]), &context.panels, &lmap)
        .map_err(|detail| Error::invalid(format!("bubble-tail-evidence-mismatch: {detail}")))?;
    Ok(())
}

pub(crate) fn migrate_page_quality_record_locked(
    locked: &LockedProject,
    page_number: usize,
) -> Result<(Value, bool)> {
    let subject_id = page_id(page_number)?;
    let relative = format!("qa/pages/{subject_id}.json");
    let root = locked.root();
    let record = read_value(root, &relative)?
        .ok_or_else(|| Error::invalid(format!("page QA record is missing: {relative}")))?;
    if !record.is_object() {
        return Err(Error::invalid("page QA record must contain a JSON object"));
    }
    if record["kind"] != "page-qa" {
        return Err(Error::invalid("page QA record kind is not page-qa"));
    }
    if record["subject_id"] != subject_id {
        return Err(Error::invalid("page QA subject does not match its path"));
    }
    let source_version = record["schema_version"].as_str();
    if source_version == Some(CURRENT_PAGE_QA_SCHEMA_VERSION) {
        return Ok((record, false));
    }
    if source_version != Some("2.0") {
        let shown = record
            .get("schema_version")
            .map(crate::validation::repr)
            .unwrap_or_else(|| "None".into());
        return Err(Error::invalid(format!(
            "page QA schema {shown} is unsupported: no migration path is registered"
        )));
    }
    let context = page_context(root, page_number)?;
    let bindings = page_bindings(&context);
    let recorded_page_digest = record["bindings"]["page_sha256"].as_str();
    if recorded_page_digest != bindings["page_sha256"].as_str() {
        return Err(Error::invalid(
            "page-quality-stale: bindings.page_sha256 bound artifact hash does not match, so the recorded review is not evidence for the page on disk",
        ));
    }
    let review = record
        .get("review")
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| Error::invalid("page QA review is missing"))?;
    let v20_issues = check_categories(&record["checks"], PAGE_QA_2_0_CHECK_IDS);
    if !v20_issues.is_empty() {
        return Err(Error::invalid(format!(
            "page QA record is not a valid schema-2.0 record: {}",
            v20_issues.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    let carried = carried_reviewer_checks(&record)?;
    let deterministic = deterministic_checks(&context);
    let mut by_id = BTreeMap::new();
    for check in deterministic.into_iter().chain(carried) {
        if let Some(id) = check["id"].as_str() {
            by_id.insert(id.to_owned(), check);
        }
    }
    let ordered: Vec<Value> = PAGE_CHECK_IDS
        .iter()
        .filter_map(|id| by_id.remove(*id))
        .collect();
    let migrated = compose_page_record(ordered, bindings, review, &subject_id);
    require_publishable(&context, &migrated)?;
    publish(
        locked,
        "page-qa-migration",
        vec![Change::Replace(relative, manifest::canonical(&migrated))],
    )?;
    Ok((migrated, true))
}
