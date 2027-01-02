use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::codec::{tidy, type_name};
use crate::{Area, DataType, Map, Order, Point};

pub const MAX_COMBINATIONS: usize = 100;

/// 기준 맵에 순서대로 적용하는 조작. `points` 를 비우면 해당하는 모든 항목에 적용한다.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Op {
    Shift {
        by: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        area: Option<Area>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        points: Vec<String>,
    },
    Order {
        to: Order,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        points: Vec<String>,
    },
    Scale {
        times: f64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        points: Vec<String>,
    },
    Retype {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<DataType>,
        to: DataType,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        points: Vec<String>,
    },
    Move {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<Area>,
        to: Area,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        points: Vec<String>,
    },
    Remove {
        points: Vec<String>,
    },
}

impl Op {
    /// 이름과 파일 이름에 붙일 짧은 표시
    pub fn label(&self) -> String {
        let tail = |points: &[String]| match points {
            [] => String::new(),
            [one] => format!(" {one}"),
            many => format!(" {}+{}", many[0], many.len() - 1),
        };
        match self {
            Op::Shift { by, area, points } => {
                let area = area.map(|area| format!(" {}", area_name(area))).unwrap_or_default();
                format!("{by:+}{area}{}", tail(points))
            }
            Op::Order { to, points } => {
                format!("{to:?}{}", tail(points)).replacen(&format!("{to:?}"), &format!("{to:?}").to_uppercase(), 1)
            }
            Op::Scale { times, points } => format!("x{times}{}", tail(points)),
            Op::Retype { to, points, .. } => format!("{}{}", type_name(*to), tail(points)),
            Op::Move { to, points, .. } => format!("{}{}", area_name(*to), tail(points)),
            Op::Remove { points } => format!("no{}", tail(points)),
        }
    }
}

fn area_name(area: Area) -> String {
    format!("{area:?}").to_lowercase()
}

/// Modbus 가 아닌 주소를 옮기는 함수. 옮길 수 없는 주소면 `None` 을 돌려준다.
pub type Shift<'a> = &'a dyn Fn(&str, i64) -> Option<String>;

pub fn apply(base: &Map, ops: &[Op]) -> Result<Map, String> {
    apply_with(base, ops, &|_, _| None)
}

pub fn apply_with(base: &Map, ops: &[Op], shift: Shift) -> Result<Map, String> {
    let mut map = base.clone();
    for op in ops {
        step(&mut map, op, shift).map_err(|error| format!("{}: {error}", op.label()))?;
    }
    Ok(map)
}

fn step(map: &mut Map, op: &Op, shift: Shift) -> Result<(), String> {
    let modbus = map.is_modbus();
    match op {
        Op::Shift { by, area, points } if !modbus => {
            if area.is_some() {
                return Err("areas belong to Modbus maps".into());
            }
            each(
                map,
                points,
                |_| true,
                |point| {
                    point.at = shift(&point.at, i64::from(*by))
                        .ok_or_else(|| format!("{} has an address that cannot be shifted by {by}", point.name))?;
                    Ok(())
                },
            )
        }
        Op::Move { .. } if !modbus => Err("areas belong to Modbus maps".into()),
        Op::Shift { by, area, points } => each(
            map,
            points,
            |point| area.is_none_or(|area| area == point.area),
            |point| {
                let moved = i64::from(point.address) + i64::from(*by);
                point.address = u16::try_from(moved).map_err(|_| format!("{} would move to address {moved}", point.name))?;
                Ok(())
            },
        ),
        Op::Order { to, points } => {
            if points.is_empty() {
                if to.is_multi() {
                    map.order = *to;
                } else {
                    map.order16 = *to;
                }
            }
            each(
                map,
                points,
                |point| !point.area.is_bit() && to.is_multi() == point.data_type.is_multi_word() && point.data_type.bytes() != 1,
                |point| {
                    point.order = if points.is_empty() { None } else { Some(*to) };
                    Ok(())
                },
            )
        }
        Op::Scale { times, points } => {
            if !times.is_finite() || *times == 0.0 {
                return Err("the scale factor must be a number other than 0".into());
            }
            let wanted = |point: &Point| {
                point.data_type.is_numeric() && point.bits.is_empty() && (!points.is_empty() || point.data_type.is_integer())
            };
            each(map, points, wanted, |point| {
                point.scale = tidy(point.scale * times);
                Ok(())
            })
        }
        Op::Retype { from, to, points } => {
            if points.is_empty() && from.is_none() {
                return Err("choose a type or points to convert".into());
            }
            each(
                map,
                points,
                |point| from.is_none_or(|from| from == point.data_type),
                |point| {
                    point.data_type = *to;
                    if point.order.is_some_and(|order| order.is_multi() != to.is_multi_word()) {
                        point.order = None;
                    }
                    Ok(())
                },
            )
        }
        Op::Move { from, to, points } => {
            if points.is_empty() && from.is_none() {
                return Err("choose an area or points to move".into());
            }
            each(
                map,
                points,
                |point| from.is_none_or(|from| from == point.area),
                |point| {
                    point.area = *to;
                    Ok(())
                },
            )
        }
        Op::Remove { points } => {
            check_names(map, points)?;
            map.points.retain(|point| !points.contains(&point.name));
            Ok(())
        }
    }
}

fn check_names(map: &Map, names: &[String]) -> Result<(), String> {
    match names.iter().find(|name| map.point(name).is_none()) {
        Some(name) => Err(format!("the base map has no point named {name}")),
        None => Ok(()),
    }
}

fn each(
    map: &mut Map,
    names: &[String],
    wanted: impl Fn(&Point) -> bool,
    mut change: impl FnMut(&mut Point) -> Result<(), String>,
) -> Result<(), String> {
    check_names(map, names)?;
    for point in map
        .points
        .iter_mut()
        .filter(|point| names.is_empty() || names.contains(&point.name))
    {
        if wanted(point) {
            change(point)?;
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Combo {
    pub label: String,
    pub ops: Vec<Op>,
}

/// 축마다 하나씩(또는 적용 안 함) 골라 모든 조합을 만든다. 결과가 기준 맵이나 다른 조합과 같으면 뺀다.
pub fn combine(base: &Map, axes: &[Vec<Op>]) -> Result<Vec<Combo>, String> {
    combine_with(base, axes, &|_, _| None)
}

pub fn combine_with(base: &Map, axes: &[Vec<Op>], shift: Shift) -> Result<Vec<Combo>, String> {
    let total = axes
        .iter()
        .try_fold(1usize, |total, axis| total.checked_mul(axis.len() + 1))
        .unwrap_or(usize::MAX)
        - 1;
    if total > MAX_COMBINATIONS {
        return Err(format!("{total} combinations; the limit is {MAX_COMBINATIONS}"));
    }
    let mut combos: Vec<Vec<Op>> = vec![vec![]];
    for axis in axes {
        combos = combos
            .iter()
            .flat_map(|ops| std::iter::once(ops.clone()).chain(axis.iter().map(|op| ops.iter().cloned().chain([op.clone()]).collect())))
            .collect();
    }
    let mut seen = vec![base.clone()];
    let mut labels = HashSet::new();
    let mut out = Vec::new();
    for ops in combos {
        let ops: Vec<Op> = ops
            .into_iter()
            .filter(|op| apply_with(base, std::slice::from_ref(op), shift).as_ref() != Ok(base))
            .collect();
        // 적용할 수 없는 조합도 남겨 사용자가 이유를 보게 한다
        if let Ok(map) = apply_with(base, &ops, shift) {
            if seen.contains(&map) {
                continue;
            }
            seen.push(map);
        }
        let label = ops.iter().map(Op::label).collect::<Vec<_>>().join(" ");
        if labels.insert(label.clone()) {
            out.push(Combo { label, ops });
        }
    }
    Ok(out)
}

/// 조합 이름을 맵 ID 로 바꾼다. 이미 쓰는 ID 면 번호를 붙인다.
pub fn variant_id(base: &str, label: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut slug = String::new();
    for c in label.replace('+', "p").to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if c == '-' && (slug.is_empty() || slug.ends_with('-')) {
            slug.push('m');
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let mut id: String = format!("{base}-{}", slug.trim_matches('-')).chars().take(58).collect();
    id = id.trim_end_matches('-').to_string();
    if !taken(&id) {
        return id;
    }
    (2..)
        .map(|number| format!("{id}-{number}"))
        .find(|id| !taken(id))
        .expect("unbounded")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate::{tests::map, validate};

    fn base() -> Map {
        let mut voltage = Point::new("voltage", Area::Holding, 0, DataType::Uint16);
        voltage.scale = 0.1;
        map(vec![
            voltage,
            Point::new("current", Area::Holding, 1, DataType::Float32),
            Point::new("run", Area::Coil, 0, DataType::Bool),
        ])
    }

    fn shift(by: i32) -> Op {
        Op::Shift {
            by,
            area: None,
            points: vec![],
        }
    }
    fn order(to: Order) -> Op {
        Op::Order { to, points: vec![] }
    }

    #[test]
    fn applies_operations_in_order() {
        let ops = [
            Op::Shift {
                by: 100,
                area: Some(Area::Holding),
                points: vec![],
            },
            order(Order::Cdab),
            Op::Scale {
                times: 0.1,
                points: vec!["voltage".into()],
            },
        ];
        let out = apply(&base(), &ops).unwrap();
        assert_eq!((out.points[0].address, out.points[1].address, out.points[2].address), (100, 101, 0));
        assert_eq!(out.points[0].scale, 0.01);
        assert_eq!(out.order_of(&out.points[1]), Order::Cdab);
        assert_eq!(out.order_of(&out.points[0]), Order::Ab);
    }

    #[test]
    fn order_overrides_a_point_setting() {
        let mut base = base();
        base.points[1].order = Some(Order::Badc);
        let out = apply(&base, &[order(Order::Dcba)]).unwrap();
        assert_eq!(out.order_of(&out.points[1]), Order::Dcba);
    }

    #[test]
    fn reports_what_cannot_be_applied() {
        assert!(apply(&base(), &[shift(-1)]).unwrap_err().contains("address -1"));
        assert!(
            apply(
                &base(),
                &[Op::Remove {
                    points: vec!["gone".into()]
                }]
            )
            .unwrap_err()
            .contains("gone")
        );
    }

    #[test]
    fn retyping_shows_the_overlap_instead_of_moving_points() {
        let out = apply(
            &base(),
            &[Op::Retype {
                from: Some(DataType::Uint16),
                to: DataType::Uint32,
                points: vec![],
            }],
        )
        .unwrap();
        assert_eq!(validate(&out)[0].code, "overlap");
    }

    #[test]
    fn combines_axes_without_duplicates() {
        let combos = combine(
            &base(),
            &[
                vec![shift(0), shift(1), shift(100)],
                vec![order(Order::Abcd), order(Order::Cdab), order(Order::Dcba)],
            ],
        )
        .unwrap();
        assert_eq!(combos.len(), 8);
        let labels: Vec<_> = combos.iter().map(|combo| combo.label.as_str()).collect();
        assert_eq!(
            labels,
            ["CDAB", "DCBA", "+1", "+1 CDAB", "+1 DCBA", "+100", "+100 CDAB", "+100 DCBA"]
        );
    }

    #[test]
    fn refuses_more_than_one_hundred() {
        let axis: Vec<Op> = (1..=10).map(shift).collect();
        assert!(combine(&base(), &[axis.clone(), axis]).unwrap_err().contains("120"));
        assert_eq!(combine(&base(), &[(1..=100).map(shift).collect()]).unwrap().len(), 100);
    }

    #[test]
    fn ids_are_usable_file_names() {
        assert_eq!(variant_id("pm", "+100 CDAB", |_| false), "pm-p100-cdab");
        assert_eq!(variant_id("pm", "-1", |_| false), "pm-m1");
        assert_eq!(variant_id("pm", "x0.1", |id| id == "pm-x0-1"), "pm-x0-1-2");
        assert!(crate::valid_id(&variant_id(&"a".repeat(64), "+1 CDAB", |_| false)));
    }

    #[test]
    fn other_protocols_shift_through_their_own_address_rule() {
        let mut map = base();
        map.family = "s7".into();
        map.points = vec![Point::tag("speed", "DB1.DBW10", DataType::Int16)];
        let bump = |at: &str, by: i64| {
            at.strip_prefix("DB1.DBW")?
                .parse::<i64>()
                .ok()
                .map(|n| format!("DB1.DBW{}", n + by))
        };
        let ops = [Op::Shift {
            by: 2,
            area: None,
            points: vec![],
        }];
        assert_eq!(apply_with(&map, &ops, &bump).unwrap().points[0].at, "DB1.DBW12");
        assert!(apply(&map, &ops).unwrap_err().contains("cannot be shifted"));
        let moved = Op::Move {
            from: None,
            to: Area::Input,
            points: vec!["speed".into()],
        };
        assert!(apply(&map, &[moved]).unwrap_err().contains("Modbus"));
    }
}
