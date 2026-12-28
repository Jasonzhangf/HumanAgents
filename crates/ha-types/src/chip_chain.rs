//! Shared typed circuit-chain builders.
//!
//! Replaces near-identical `#[compile_chips]` static-chain wrapper functions with
//! declarative specs plus thin constructors, while preserving compile-time port
//! validation and `CompositeChip::inspect` output.

use pipeline_runtime::ontology::{
    chain_graph, CompositeChip, Effect, ExecutionStep, Inspection, TypedChip,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipStepSpec {
    pub chip: &'static str,
    pub input: &'static str,
    pub output: &'static str,
    pub effect: Effect,
}

impl ChipStepSpec {
    pub const fn new(
        chip: &'static str,
        input: &'static str,
        output: &'static str,
        effect: Effect,
    ) -> Self {
        Self {
            chip,
            input,
            output,
            effect,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipChainSpec<const N: usize> {
    pub id: &'static str,
    pub input: &'static str,
    pub output: &'static str,
    pub steps: [ChipStepSpec; N],
}

const fn same_str(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

impl<const N: usize> ChipChainSpec<N> {
    pub const fn new(
        id: &'static str,
        input: &'static str,
        output: &'static str,
        steps: [ChipStepSpec; N],
    ) -> Self {
        assert!(N >= 2 && !id.is_empty() && !input.is_empty() && !output.is_empty());
        let mut i = 0;
        let mut next = input;
        while i < N {
            let step = &steps[i];
            assert!(
                same_str(next, step.input)
                    && !step.chip.is_empty()
                    && !step.output.is_empty()
                    && !same_str(step.input, step.output)
            );
            let mut j = 0;
            while j < i {
                assert!(
                    !same_str(step.chip, steps[j].chip)
                        && !same_str(step.output, steps[j].output)
                );
                j += 1;
            }
            next = step.output;
            i += 1;
        }
        assert!(same_str(next, output));
        Self {
            id,
            input,
            output,
            steps,
        }
    }
}

fn inspect_chain<const N: usize>(spec: &ChipChainSpec<N>) -> Inspection {
    let rows: Vec<(&str, &str, &str)> = spec
        .steps
        .iter()
        .map(|step| (step.chip, step.input, step.output))
        .collect();
    Inspection {
        graph: chain_graph(spec.id, spec.input, spec.output, &rows),
        execution: spec
            .steps
            .iter()
            .map(|step| ExecutionStep {
                chip: step.chip.into(),
                effect: Some(step.effect),
            })
            .collect(),
    }
}

pub struct Chain2<C, I, M, O> {
    spec: &'static ChipChainSpec<2>,
    first: TypedChip<C, I, M>,
    second: TypedChip<C, M, O>,
}

impl<C, I, M, O> Chain2<C, I, M, O> {
    pub fn new(
        spec: &'static ChipChainSpec<2>,
        first: TypedChip<C, I, M>,
        second: TypedChip<C, M, O>,
    ) -> Self {
        Self {
            spec,
            first,
            second,
        }
    }
}

impl<C, I, M, O> CompositeChip<C, I, O> for Chain2<C, I, M, O> {
    fn run(&self, context: &C, input: I) -> Result<O, String> {
        let middle = (self.first)(context, input)?;
        (self.second)(context, middle)
    }

    fn inspect(&self) -> Inspection {
        inspect_chain(self.spec)
    }
}

pub struct Chain3<C, I, M1, M2, O> {
    spec: &'static ChipChainSpec<3>,
    first: TypedChip<C, I, M1>,
    second: TypedChip<C, M1, M2>,
    third: TypedChip<C, M2, O>,
}

impl<C, I, M1, M2, O> Chain3<C, I, M1, M2, O> {
    pub fn new(
        spec: &'static ChipChainSpec<3>,
        first: TypedChip<C, I, M1>,
        second: TypedChip<C, M1, M2>,
        third: TypedChip<C, M2, O>,
    ) -> Self {
        Self {
            spec,
            first,
            second,
            third,
        }
    }
}

impl<C, I, M1, M2, O> CompositeChip<C, I, O> for Chain3<C, I, M1, M2, O> {
    fn run(&self, context: &C, input: I) -> Result<O, String> {
        let middle1 = (self.first)(context, input)?;
        let middle2 = (self.second)(context, middle1)?;
        (self.third)(context, middle2)
    }

    fn inspect(&self) -> Inspection {
        inspect_chain(self.spec)
    }
}

pub struct Chain4<C, I, M1, M2, M3, O> {
    spec: &'static ChipChainSpec<4>,
    first: TypedChip<C, I, M1>,
    second: TypedChip<C, M1, M2>,
    third: TypedChip<C, M2, M3>,
    fourth: TypedChip<C, M3, O>,
}

impl<C, I, M1, M2, M3, O> Chain4<C, I, M1, M2, M3, O> {
    pub fn new(
        spec: &'static ChipChainSpec<4>,
        first: TypedChip<C, I, M1>,
        second: TypedChip<C, M1, M2>,
        third: TypedChip<C, M2, M3>,
        fourth: TypedChip<C, M3, O>,
    ) -> Self {
        Self {
            spec,
            first,
            second,
            third,
            fourth,
        }
    }
}

impl<C, I, M1, M2, M3, O> CompositeChip<C, I, O> for Chain4<C, I, M1, M2, M3, O> {
    fn run(&self, context: &C, input: I) -> Result<O, String> {
        let middle1 = (self.first)(context, input)?;
        let middle2 = (self.second)(context, middle1)?;
        let middle3 = (self.third)(context, middle2)?;
        (self.fourth)(context, middle3)
    }

    fn inspect(&self) -> Inspection {
        inspect_chain(self.spec)
    }
}