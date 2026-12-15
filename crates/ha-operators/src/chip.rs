//! Zero-overhead typed Chip composition.
//!
//! A `TypedChip<C, I, O, E>` is one step `(&C, I) -> Result<O, E>`. `ChainN` combinators
//! connect steps statically: step k's output type must equal step k+1's input type, or the
//! chain does not compile. All combinators are monomorphized generics (no boxing, no dynamic
//! dispatch). A failing step stops the chain; downstream steps never run.
//!
//! `Composite` names a chain as one sub-graph. Its `inspect()` lists the steps of its own
//! layer in execution order; when nested inside a parent chain it contributes one step.

use std::marker::PhantomData;

/// Declared side-effect class of a step, ordered from weakest to strongest.
/// Declarations are metadata; they do not prove or prevent actual effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChipEffect {
    Pure,
    Read,
    Write,
    External,
}

/// Public port description of one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipStepMeta {
    pub name: &'static str,
    pub input_port: &'static str,
    pub output_port: &'static str,
    pub effect: ChipEffect,
}

impl ChipStepMeta {
    pub const fn new(
        name: &'static str,
        input_port: &'static str,
        output_port: &'static str,
        effect: ChipEffect,
    ) -> Self {
        Self { name, input_port, output_port, effect }
    }
}

/// One typed step. `steps()` reports what this chip contributes to its parent layer.
pub trait TypedChip<C: ?Sized, I, O, E> {
    fn run(&self, ctx: &C, input: I) -> Result<O, E>;
    fn steps(&self) -> Vec<ChipStepMeta>;
}

/// A named sub-graph. `run` is inherited from `TypedChip`; `inspect` lists this layer's steps.
pub trait CompositeChip<C: ?Sized, I, O, E>: TypedChip<C, I, O, E> {
    fn name(&self) -> &'static str;
    fn inspect(&self) -> Vec<ChipStepMeta>;
}

/// Checks that each step's output port name equals the next step's input port name.
pub fn verify_port_wiring(steps: &[ChipStepMeta]) -> Result<(), String> {
    for pair in steps.windows(2) {
        if pair[0].output_port != pair[1].input_port {
            return Err(format!(
                "chip `{}` outputs `{}` but next chip `{}` expects `{}`",
                pair[0].name, pair[0].output_port, pair[1].name, pair[1].input_port
            ));
        }
    }
    Ok(())
}

/// Wraps a plain function or closure as one step.
pub struct FnChip<F> {
    meta: ChipStepMeta,
    f: F,
}

impl<F> FnChip<F> {
    pub const fn new(
        name: &'static str,
        input_port: &'static str,
        output_port: &'static str,
        effect: ChipEffect,
        f: F,
    ) -> Self {
        Self { meta: ChipStepMeta::new(name, input_port, output_port, effect), f }
    }
}

impl<C: ?Sized, I, O, E, F> TypedChip<C, I, O, E> for FnChip<F>
where
    F: Fn(&C, I) -> Result<O, E>,
{
    #[inline]
    fn run(&self, ctx: &C, input: I) -> Result<O, E> {
        (self.f)(ctx, input)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![self.meta]
    }
}

/// Two steps in sequence: `I -> M -> O`.
pub struct Chain2<S1, S2, M> {
    s1: S1,
    s2: S2,
    _ports: PhantomData<fn(M) -> M>,
}

impl<S1, S2, M> Chain2<S1, S2, M> {
    pub const fn new(s1: S1, s2: S2) -> Self {
        Self { s1, s2, _ports: PhantomData }
    }
}

impl<C: ?Sized, I, M, O, E, S1, S2> TypedChip<C, I, O, E> for Chain2<S1, S2, M>
where
    S1: TypedChip<C, I, M, E>,
    S2: TypedChip<C, M, O, E>,
{
    #[inline]
    fn run(&self, ctx: &C, input: I) -> Result<O, E> {
        let m = self.s1.run(ctx, input)?;
        self.s2.run(ctx, m)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        let mut out = self.s1.steps();
        out.extend(self.s2.steps());
        out
    }
}

/// Three steps in sequence: `I -> M1 -> M2 -> O`.
pub struct Chain3<S1, S2, S3, M1, M2> {
    s1: S1,
    s2: S2,
    s3: S3,
    _ports: PhantomData<fn(M1, M2) -> (M1, M2)>,
}

impl<S1, S2, S3, M1, M2> Chain3<S1, S2, S3, M1, M2> {
    pub const fn new(s1: S1, s2: S2, s3: S3) -> Self {
        Self { s1, s2, s3, _ports: PhantomData }
    }
}

impl<C: ?Sized, I, M1, M2, O, E, S1, S2, S3> TypedChip<C, I, O, E> for Chain3<S1, S2, S3, M1, M2>
where
    S1: TypedChip<C, I, M1, E>,
    S2: TypedChip<C, M1, M2, E>,
    S3: TypedChip<C, M2, O, E>,
{
    #[inline]
    fn run(&self, ctx: &C, input: I) -> Result<O, E> {
        let m1 = self.s1.run(ctx, input)?;
        let m2 = self.s2.run(ctx, m1)?;
        self.s3.run(ctx, m2)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        let mut out = self.s1.steps();
        out.extend(self.s2.steps());
        out.extend(self.s3.steps());
        out
    }
}

/// Four steps in sequence: `I -> M1 -> M2 -> M3 -> O`.
pub struct Chain4<S1, S2, S3, S4, M1, M2, M3> {
    s1: S1,
    s2: S2,
    s3: S3,
    s4: S4,
    _ports: PhantomData<fn(M1, M2, M3) -> (M1, M2, M3)>,
}

impl<S1, S2, S3, S4, M1, M2, M3> Chain4<S1, S2, S3, S4, M1, M2, M3> {
    pub const fn new(s1: S1, s2: S2, s3: S3, s4: S4) -> Self {
        Self { s1, s2, s3, s4, _ports: PhantomData }
    }
}

impl<C: ?Sized, I, M1, M2, M3, O, E, S1, S2, S3, S4> TypedChip<C, I, O, E>
    for Chain4<S1, S2, S3, S4, M1, M2, M3>
where
    S1: TypedChip<C, I, M1, E>,
    S2: TypedChip<C, M1, M2, E>,
    S3: TypedChip<C, M2, M3, E>,
    S4: TypedChip<C, M3, O, E>,
{
    #[inline]
    fn run(&self, ctx: &C, input: I) -> Result<O, E> {
        let m1 = self.s1.run(ctx, input)?;
        let m2 = self.s2.run(ctx, m1)?;
        let m3 = self.s3.run(ctx, m2)?;
        self.s4.run(ctx, m3)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        let mut out = self.s1.steps();
        out.extend(self.s2.steps());
        out.extend(self.s3.steps());
        out.extend(self.s4.steps());
        out
    }
}

/// Five steps in sequence: `I -> M1 -> M2 -> M3 -> M4 -> O`.
pub struct Chain5<S1, S2, S3, S4, S5, M1, M2, M3, M4> {
    s1: S1,
    s2: S2,
    s3: S3,
    s4: S4,
    s5: S5,
    _ports: PhantomData<fn(M1, M2, M3, M4) -> (M1, M2, M3, M4)>,
}

impl<S1, S2, S3, S4, S5, M1, M2, M3, M4> Chain5<S1, S2, S3, S4, S5, M1, M2, M3, M4> {
    pub const fn new(s1: S1, s2: S2, s3: S3, s4: S4, s5: S5) -> Self {
        Self { s1, s2, s3, s4, s5, _ports: PhantomData }
    }
}

impl<C: ?Sized, I, M1, M2, M3, M4, O, E, S1, S2, S3, S4, S5> TypedChip<C, I, O, E>
    for Chain5<S1, S2, S3, S4, S5, M1, M2, M3, M4>
where
    S1: TypedChip<C, I, M1, E>,
    S2: TypedChip<C, M1, M2, E>,
    S3: TypedChip<C, M2, M3, E>,
    S4: TypedChip<C, M3, M4, E>,
    S5: TypedChip<C, M4, O, E>,
{
    #[inline]
    fn run(&self, ctx: &C, input: I) -> Result<O, E> {
        let m1 = self.s1.run(ctx, input)?;
        let m2 = self.s2.run(ctx, m1)?;
        let m3 = self.s3.run(ctx, m2)?;
        let m4 = self.s4.run(ctx, m3)?;
        self.s5.run(ctx, m4)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        let mut out = self.s1.steps();
        out.extend(self.s2.steps());
        out.extend(self.s3.steps());
        out.extend(self.s4.steps());
        out.extend(self.s5.steps());
        out
    }
}

/// Named sub-graph over a chain. Nested in a parent it reports one step whose ports are the
/// chain's outer ports and whose effect is the strongest inner effect.
pub struct Composite<Ch> {
    name: &'static str,
    chain: Ch,
}

impl<Ch> Composite<Ch> {
    pub const fn new(name: &'static str, chain: Ch) -> Self {
        Self { name, chain }
    }
}

impl<C: ?Sized, I, O, E, Ch> TypedChip<C, I, O, E> for Composite<Ch>
where
    Ch: TypedChip<C, I, O, E>,
{
    #[inline]
    fn run(&self, ctx: &C, input: I) -> Result<O, E> {
        self.chain.run(ctx, input)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        let inner = self.chain.steps();
        let (Some(first), Some(last)) = (inner.first(), inner.last()) else {
            return Vec::new();
        };
        let effect = inner.iter().map(|s| s.effect).max().unwrap_or(ChipEffect::Pure);
        vec![ChipStepMeta::new(self.name, first.input_port, last.output_port, effect)]
    }
}

impl<C: ?Sized, I, O, E, Ch> CompositeChip<C, I, O, E> for Composite<Ch>
where
    Ch: TypedChip<C, I, O, E>,
{
    fn name(&self) -> &'static str {
        self.name
    }

    fn inspect(&self) -> Vec<ChipStepMeta> {
        self.chain.steps()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Count(usize);

    #[derive(Default)]
    struct Probe {
        render_calls: Cell<usize>,
    }

    fn trim() -> impl TypedChip<Probe, String, String, String> {
        FnChip::new("trim", "raw", "clean", ChipEffect::Pure, |_: &Probe, s: String| {
            let text = s.trim();
            if text.is_empty() {
                return Err("empty".to_string());
            }
            Ok(text.to_string())
        })
    }

    fn count() -> impl TypedChip<Probe, String, Count, String> {
        FnChip::new("count", "clean", "size", ChipEffect::Read, |_: &Probe, s: String| {
            Ok(Count(s.chars().count()))
        })
    }

    fn render() -> impl TypedChip<Probe, Count, String, String> {
        FnChip::new("render", "size", "message", ChipEffect::Write, |p: &Probe, n: Count| {
            p.render_calls.set(p.render_calls.get() + 1);
            Ok(n.0.to_string())
        })
    }

    fn measure() -> impl CompositeChip<Probe, String, Count, String> {
        Composite::new("measure", Chain2::new(trim(), count()))
    }

    fn report() -> impl CompositeChip<Probe, String, String, String> {
        Composite::new("report", Chain2::new(measure(), render()))
    }

    #[test]
    fn typed_ports_compose_and_run_in_order() {
        let probe = Probe::default();
        assert_eq!(report().run(&probe, " 测试 ".into()), Ok("2".to_string()));
        assert_eq!(probe.render_calls.get(), 1);
        let flat = Composite::new("flat", Chain3::new(trim(), count(), render()));
        assert_eq!(flat.run(&probe, "abc".into()), Ok("3".to_string()));
    }

    #[test]
    fn inspect_lists_current_layer_in_execution_order() {
        let names = |steps: Vec<ChipStepMeta>| steps.iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names(report().inspect()), ["measure", "render"]);
        assert_eq!(names(measure().inspect()), ["trim", "count"]);
        let nested = report().inspect();
        assert_eq!(nested[0], ChipStepMeta::new("measure", "raw", "size", ChipEffect::Read));
        verify_port_wiring(&report().inspect()).unwrap();
        verify_port_wiring(&measure().inspect()).unwrap();
    }

    #[test]
    fn early_error_short_circuits_downstream_steps() {
        let probe = Probe::default();
        assert_eq!(report().run(&probe, "   ".into()), Err("empty".to_string()));
        assert_eq!(probe.render_calls.get(), 0, "render must not run after trim fails");
    }

    #[test]
    fn port_name_mismatch_is_reported() {
        let steps = [
            ChipStepMeta::new("a", "in", "x", ChipEffect::Pure),
            ChipStepMeta::new("b", "y", "out", ChipEffect::Pure),
        ];
        assert!(verify_port_wiring(&steps).unwrap_err().contains("`a` outputs `x`"));
    }

    #[test]
    fn chain4_and_chain5_thread_values_through_every_step() {
        let inc = || FnChip::new("inc", "n", "n", ChipEffect::Pure, |_: &(), n: u32| Ok::<u32, String>(n + 1));
        assert_eq!(Chain4::new(inc(), inc(), inc(), inc()).run(&(), 0), Ok(4));
        let five = Chain5::new(inc(), inc(), inc(), inc(), inc());
        assert_eq!(five.run(&(), 0), Ok(5));
        assert_eq!(five.steps().len(), 5);
    }
}
