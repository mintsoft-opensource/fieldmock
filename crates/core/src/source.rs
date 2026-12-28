use std::f64::consts::TAU;

use rand::Rng;

use crate::codec::tidy;
use crate::{DataType, Point, Source, Value};

/// 다음 값을 만든다. `elapsed` 는 기기 시작 후 초, `previous` 는 직전 생성값(반올림 전)이다.
pub fn next(point: &Point, elapsed: f64, previous: Option<f64>) -> (Value, Option<f64>) {
    let Some(source) = &point.source else {
        return (initial(point), None);
    };
    let phase = |period: f64| (elapsed / period).fract();
    let mut rng = rand::rng();
    let number = match *source {
        Source::Fixed { ref value } => return (value.clone(), None),
        Source::Sine { min, max, period_sec } => min + (max - min) * (1.0 + (TAU * phase(period_sec)).sin()) / 2.0,
        Source::Saw { min, max, period_sec } => min + (max - min) * phase(period_sec),
        Source::Square { min, max, period_sec } => {
            if phase(period_sec) < 0.5 {
                max
            } else {
                min
            }
        }
        Source::Random { min, max } => rng.random_range(min..=max),
        Source::Walk { min, max, step } => {
            let from = previous.unwrap_or((min + max) / 2.0);
            (from + rng.random_range(-step..=step)).clamp(min, max)
        }
        Source::Counter { min, max, step } => match previous {
            Some(value) if value + step <= max => (value + step).max(min),
            _ => min,
        },
    };
    let value = match point.data_type {
        DataType::Bool => Value::Bool(number >= 0.5),
        kind if kind.is_integer() && !point.is_scaled() => Value::from_i128(number.round() as i128),
        _ => Value::Float(tidy(number)),
    };
    (value, Some(number))
}

pub fn initial(point: &Point) -> Value {
    match point.data_type {
        DataType::Bool => Value::Bool(false),
        DataType::String => Value::Text(String::new()),
        kind if kind.is_integer() && point.is_scaled() => Value::Float(point.offset),
        kind if kind.is_integer() => Value::Int(0),
        _ => Value::Float(point.offset),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Area;

    fn with(source: Source) -> Point {
        let mut point = Point::new("p", Area::Holding, 0, DataType::Float64);
        point.source = Some(source);
        point
    }

    #[test]
    fn generators_stay_inside_their_range() {
        let sources = [
            Source::Sine {
                min: 218.0,
                max: 222.0,
                period_sec: 7.0,
            },
            Source::Saw {
                min: 218.0,
                max: 222.0,
                period_sec: 7.0,
            },
            Source::Square {
                min: 218.0,
                max: 222.0,
                period_sec: 7.0,
            },
            Source::Random { min: 218.0, max: 222.0 },
            Source::Walk {
                min: 218.0,
                max: 222.0,
                step: 3.0,
            },
            Source::Counter {
                min: 218.0,
                max: 222.0,
                step: 1.5,
            },
        ];
        for source in sources {
            let point = with(source);
            let mut previous = None;
            for tick in 0..200 {
                let value = next(&point, f64::from(tick) * 0.25, previous).1.unwrap();
                assert!((218.0..=222.0).contains(&value), "{value} {point:?}");
                previous = Some(value);
            }
        }
    }

    #[test]
    fn counter_wraps_to_min() {
        let point = with(Source::Counter {
            min: 0.0,
            max: 2.0,
            step: 1.0,
        });
        let mut value = None;
        let seen: Vec<f64> = (0..5)
            .map(|_| {
                value = next(&point, 0.0, value).1;
                value.unwrap()
            })
            .collect();
        assert_eq!(seen, [0.0, 1.0, 2.0, 0.0, 1.0]);
    }
}
