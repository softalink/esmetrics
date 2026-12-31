//! Transforms of individual values.
use anyhow::{Result, bail};

use super::{TransformFuncArg, do_transform_values, expect_args_num, get_scalar, get_string};
use crate::gocompat::math::{float_to_int, float_to_uint, pow10};
use crate::gocompat::time::{Civil, Location, civil};
use crate::promql::eval_config::{EvalConfig, eval_number, eval_time};
use crate::promql::timeseries::Timeseries;

pub(super) fn one_arg(tfa: &mut TransformFuncArg, tf: impl Fn(f64) -> f64) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    let arg = std::mem::take(&mut tfa.args[0]);
    let tfe = |values: &mut [f64]| {
        for v in values {
            *v = tf(*v);
        }
    };
    do_transform_values(arg, tfe, tfa.fe)
}

/// Runs `clamp` and friends: `tf` gets a value and its index.
fn clamp_values(tfa: &mut TransformFuncArg, tf: impl Fn(usize, &mut f64)) -> Result<Vec<Timeseries>> {
    let arg = std::mem::take(&mut tfa.args[0]);
    let tfe = |values: &mut [f64]| {
        for (i, v) in values.iter_mut().enumerate() {
            tf(i, v);
        }
    };
    do_transform_values(arg, tfe, tfa.fe)
}

pub(super) fn transform_clamp(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 3)?;
    let mins = get_scalar(&tfa.args[1], 1)?.to_vec();
    let maxs = get_scalar(&tfa.args[2], 2)?.to_vec();
    clamp_values(tfa, |i, v| {
        if *v > maxs[i] {
            *v = maxs[i];
        } else if *v < mins[i] {
            *v = mins[i];
        }
    })
}

pub(super) fn transform_clamp_max(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 2)?;
    let maxs = get_scalar(&tfa.args[1], 1)?.to_vec();
    clamp_values(tfa, |i, v| {
        if *v > maxs[i] {
            *v = maxs[i];
        }
    })
}

pub(super) fn transform_clamp_min(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 2)?;
    let mins = get_scalar(&tfa.args[1], 1)?.to_vec();
    clamp_values(tfa, |i, v| {
        if *v < mins[i] {
            *v = mins[i];
        }
    })
}

pub(super) fn date_time(tfa: &mut TransformFuncArg, f: fn(Civil) -> i64) -> Result<Vec<Timeseries>> {
    if tfa.args.len() > 1 {
        bail!("too many args; got {}; want up to 1", tfa.args.len());
    }
    let arg = match tfa.args.first_mut() {
        Some(arg) => std::mem::take(arg),
        None => eval_time(tfa.ec),
    };
    let tf = |values: &mut [f64]| {
        for v in values {
            if !v.is_nan() {
                *v = f(civil(float_to_int(*v))) as f64;
            }
        }
    };
    do_transform_values(arg, tf, tfa.fe)
}

pub(super) fn days_in_month(t: Civil) -> i64 {
    // Go checks the leap year of the year truncated to 32 bits.
    let y = t.year as u32;
    let is_leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    match t.month {
        2 if is_leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(super) fn zero_args(tfa: &mut TransformFuncArg, f: fn(&EvalConfig) -> f64) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 0)?;
    Ok(eval_number(tfa.ec, f(tfa.ec)))
}

pub(super) fn transform_time(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 0)?;
    Ok(eval_time(tfa.ec))
}

pub(super) fn transform_round(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    let n_args = tfa.args.len();
    if n_args != 1 && n_args != 2 {
        bail!("unexpected number of args: {n_args}; want 1 or 2");
    }
    let nearest =
        if n_args == 1 { eval_number(tfa.ec, 1.0).remove(0).values } else { get_scalar(&tfa.args[1], 1)?.to_vec() };
    let arg = std::mem::take(&mut tfa.args[0]);
    let tf = |values: &mut [f64]| {
        let mut n_prev = 0.0;
        let mut p10 = 0.0;
        for (i, value) in values.iter_mut().enumerate() {
            let n = nearest[i];
            if n != n_prev {
                n_prev = n;
                let (_, e) = esm_encoding::decimal::from_float(n);
                p10 = pow10(-i32::from(e));
            }
            let mut v = *value;
            v += 0.5 * n.copysign(v);
            v -= v % n;
            *value = (v * p10).trunc() / p10;
        }
    };
    do_transform_values(arg, tf, tfa.fe)
}

pub(super) fn transform_sgn(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    clamp_values(tfa, |_, v| {
        *v = if *v < 0.0 {
            -1.0
        } else if *v > 0.0 {
            1.0
        } else {
            0.0
        };
    })
}

pub(super) fn bitmap(tfa: &mut TransformFuncArg, f: fn(u64, u64) -> u64) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 2)?;
    let ns = get_scalar(&tfa.args[1], 1)?.to_vec();
    clamp_values(tfa, |i, v| {
        let w = ns[i];
        *v = if !v.is_nan() && !w.is_nan() { f(float_to_uint(*v), float_to_uint(w)) as f64 } else { f64::NAN };
    })
}

pub(super) fn transform_timezone_offset(tfa: &mut TransformFuncArg) -> Result<Vec<Timeseries>> {
    expect_args_num(&tfa.args, 1)?;
    let name = get_string(&tfa.args[0], 0).map_err(|err| err.context("cannot get timezone name"))?;
    let name = String::from_utf8_lossy(name).into_owned();
    let loc = Location::load(&name)
        .map_err(|err| err.context(format!("cannot load timezone {}", esm_runtime::gofmt::quote(&name))))?;
    let mut tss = eval_number(tfa.ec, f64::NAN);
    let ts = &mut tss[0];
    for (v, &timestamp) in ts.values.iter_mut().zip(ts.timestamps.iter()) {
        *v = loc.offset(timestamp / 1000) as f64;
    }
    Ok(tss)
}
