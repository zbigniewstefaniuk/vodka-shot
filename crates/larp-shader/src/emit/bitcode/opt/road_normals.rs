use super::super::{Attr, FxHashMap, Module, Op, TypeDef, V};

const SAMPLE: &str = "dx.op.sample.f32";
const SAMPLE_WITH_GRADIENTS: &str = "dx.op.sampleGrad.f32";
const SAMPLE_ARGS: usize = 11;
const SAMPLE_GRAD: u32 = 63;
const DERIV_FINE_X: u32 = 85;
const DERIV_FINE_Y: u32 = 86;
const GRADIENTS_AT: usize = 10;
const RED_GREEN: u32 = 0b11;

#[derive(Clone, Copy)]
struct LayerRead {
    block: usize,
    sample: u32,
    chosen_by: V,
    join: usize,
    uv_pairs: [V; 4],
}

impl Module {
    pub(super) fn road_normal_gradients(&mut self) {
        let Some(&sample) = self.func_ids.get(SAMPLE) else { return };
        let reads = self.layer_reads(sample);
        let Some(&LayerRead { join, uv_pairs, .. }) = reads.first() else { return };
        let tree = self.dominator_tree();
        let in_branches_below_the_join = reads.iter().all(|read| {
            read.join == join
                && read.uv_pairs == uv_pairs
                && read.block != join
                && Self::dominates(&tree.idom, join, read.block)
        });
        if in_branches_below_the_join {
            self.read_layers_with_gradients(sample, join, uv_pairs, &reads);
        }
    }

    fn layer_reads(&self, sample: u32) -> Vec<LayerRead> {
        let mut joins = FxHashMap::default();
        let mut channels = FxHashMap::<u32, u32>::default();
        for (number, block) in self.blocks.iter().enumerate() {
            joins.extend(block.phis.iter().map(|&phi| (V::Inst(phi), number)));
            for &inst in &block.body {
                if let Op::Extract(V::Inst(value), channel @ 0..=3) = self.insts[inst as usize].op {
                    *channels.entry(value).or_default() |= 1 << channel;
                }
            }
        }
        let mut reads = Vec::new();
        for (number, block) in self.blocks.iter().enumerate() {
            for &inst in &block.body {
                let Op::Call(function, args) = &self.insts[inst as usize].op else { continue };
                if *function != sample || args.len() != SAMPLE_ARGS || channels.get(&inst) != Some(&RED_GREEN) {
                    continue;
                }
                let (Some(&Op::Select(chosen_by, u, other_u)), Some(&Op::Select(v_chosen_by, v, other_v))) =
                    (self.op_of(args[3]), self.op_of(args[4]))
                else {
                    continue;
                };
                let uv_pairs = [u, v, other_u, other_v];
                let Some(&join) = joins.get(&u) else { continue };
                if chosen_by == v_chosen_by && uv_pairs.iter().all(|part| joins.get(part) == Some(&join)) {
                    reads.push(LayerRead { block: number, sample: inst, chosen_by, join, uv_pairs });
                }
            }
        }
        reads
    }

    fn read_layers_with_gradients(&mut self, sample: u32, join: usize, uv_pairs: [V; 4], reads: &[LayerRead]) {
        let TypeDef::Func(result, mut params) = self.types[self.funcs[sample as usize].ty.0 as usize].clone() else {
            return;
        };
        let (float, int) = (self.float(), self.int(32));
        let unary_type = self.func_ty(float, vec![int, float]);
        let unary = self.function("dx.op.unary.f32", unary_type, Some(Attr::ReadNone), false);
        let gradients = [DERIV_FINE_X, DERIV_FINE_Y].map(|opcode| {
            let code = self.i32(opcode);
            uv_pairs.map(|part| self.call(join, unary, vec![code, part]))
        });
        params.extend([float; 6]);
        let grad_type = self.func_ty(result, params);
        let V::Func(sample_grad) = self.function(SAMPLE_WITH_GRADIENTS, grad_type, Some(Attr::ReadOnly), false) else {
            return;
        };
        let opcode = self.i32(SAMPLE_GRAD);
        let no_third_axis = self.undef(float);
        for read in reads {
            let Some(position) = self.blocks[read.block].body.iter().position(|&inst| inst == read.sample) else {
                return;
            };
            let from_the_read_on = self.blocks[read.block].body.split_off(position);
            let chosen = gradients.map(|[u, v, other_u, other_v]| {
                [
                    self.select(read.block, read.chosen_by, u, other_u),
                    self.select(read.block, read.chosen_by, v, other_v),
                    no_third_axis,
                ]
            });
            self.blocks[read.block].body.extend(from_the_read_on);
            if let Op::Call(function, args) = &mut self.insts[read.sample as usize].op {
                *function = sample_grad;
                args[0] = opcode;
                args.splice(GRADIENTS_AT..GRADIENTS_AT, chosen.into_iter().flatten());
            }
        }
        self.drop_unused_functions();
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{Term, pred};
    use super::*;

    const SAMPLE_OPCODE: u32 = 60;
    const LAYERS: usize = 4;
    const JOIN: usize = 3;

    fn road() -> (Module, Vec<usize>) {
        let mut m = Module::default();
        let (entry, near, far, join) = (m.new_block(), m.new_block(), m.new_block(), m.new_block());
        let (float, int) = (m.float(), m.int(32));
        let input = m.global("varying", float, 3);
        let depth = m.load(entry, input);
        let half = m.f32(0.5f32.to_bits());
        let is_near = m.cmp(entry, pred::OGT, depth, half);
        m.terminate(entry, Term::CondBr(is_near, near, far));
        m.terminate(near, Term::Br(join));
        m.terminate(far, Term::Br(join));
        let uv_pairs = [(); 4].map(|()| {
            let part = m.phi(join, float);
            m.set_phi(part, vec![(depth, near), (half, far)]);
            part
        });
        let result = m.named_struct("dx.types.ResRet.f32", vec![float, float, float, float, int]);
        let params = vec![int, int, int, float, float, float, float, int, int, int, float];
        let sample_type = m.func_ty(result, params);
        let sample = m.function(SAMPLE, sample_type, Some(Attr::ReadOnly), false);
        let opcode = m.i32(SAMPLE_OPCODE);
        let (zero, no_float, no_int) = (m.i32(0), m.undef(float), m.undef(int));
        let mut block = join;
        let mut blocks = Vec::new();
        for _ in 0..LAYERS {
            let (layer, next) = (m.new_block(), m.new_block());
            let has_weight = m.cmp(block, pred::OGT, depth, half);
            m.terminate(block, Term::CondBr(has_weight, layer, next));
            let u = m.select(layer, is_near, uv_pairs[0], uv_pairs[2]);
            let v = m.select(layer, is_near, uv_pairs[1], uv_pairs[3]);
            let args = vec![opcode, zero, zero, u, v, no_float, no_float, no_int, no_int, no_int, no_float];
            let read = m.call(layer, sample, args);
            for channel in 0..2 {
                let value = m.extract(layer, read, channel);
                m.store(layer, input, value);
            }
            m.terminate(layer, Term::Br(next));
            blocks.push(layer);
            block = next;
        }
        m.terminate(block, Term::Ret);
        (m, blocks)
    }

    fn calls<'m>(m: &'m Module, block: usize, name: &str) -> Vec<&'m [V]> {
        m.blocks[block].body.iter().filter_map(|&inst| m.call_args(V::Inst(inst), name)).collect()
    }

    #[test]
    fn layers_read_with_the_gradients_of_their_join() {
        let (mut m, layers) = road();
        m.road_normal_gradients();
        assert_eq!(calls(&m, JOIN, "dx.op.unary.f32").len(), 8);
        for &layer in &layers {
            assert!(calls(&m, layer, SAMPLE).is_empty());
            let reads = calls(&m, layer, SAMPLE_WITH_GRADIENTS);
            let [args] = reads.as_slice() else { panic!("one read for each layer") };
            assert_eq!(args.len(), SAMPLE_ARGS + 6);
            assert_eq!(m.int_value(args[0]), Some(i64::from(SAMPLE_GRAD)));
        }
        assert!(!m.funcs.iter().any(|f| f.name == SAMPLE));
    }

    #[test]
    fn layers_stay_as_they_are_when_one_reads_before_the_branches() {
        let (mut m, layers) = road();
        let moved = std::mem::take(&mut m.blocks[layers[0]].body);
        m.blocks[JOIN].body.splice(0..0, moved);
        m.road_normal_gradients();
        assert_eq!(calls(&m, JOIN, SAMPLE).len(), 1);
        for &layer in &layers[1..] {
            assert_eq!(calls(&m, layer, SAMPLE).len(), 1);
        }
    }
}
