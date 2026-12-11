//! Classify ARM64 instruction words for the simulator's interpreter.

const CACHE_SIZE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Opcode {
    LoadStore,
    AddSubImmediate,
    BranchConditional,
    CompareBranch,
    BranchImmediate,
    HintOrBarrier,
    Return,
    LogicalImmediate,
    LogicalShiftedRegister,
    DataProcessing1Source,
    DataProcessing2Source,
    DataProcessing3Source,
    ConditionalCompare,
    LoadLiteral,
    LoadExclusive,
    StoreExclusive,
    CompareAndSwap,
    ExtractRegister,
    MoveWide,
    BranchRegister,
    ConditionalSelect,
    TestBitBranch,
    Address,
    LoadStorePair,
    SimdLoadStorePair,
    Bitfield,
    AddSubExtendedRegister,
    AddSubShiftedRegister,
    /// ADC, ADCS, SBC, and SBCS.
    AddSubCarry,
    LoadStoreRcpc,
    LoadStoreHalfword,
    StoreByte,
    LoadByte,
    LoadSignedWord,
    FloatMoveImmediate,
    Float1Source,
    Float2Source,
    FloatCompare,
    FloatConditionalCompare,
    FloatConditionalSelect,
    FloatIntegerConvert,
    FloatFixedPointConvert,
    SimdVariableShift,
    FloatFusedMultiplyAdd,
    SimdFloat2Source,
    SimdFloat1Source,
    SimdFloatResize,
    SimdFloatIntegerConvert,
    SimdFloatRound,
    SimdFloatIndexedMultiply,
    SimdIntegerIndexedMultiply,
    SimdFloatAbsoluteDifference,
    SimdScalarAddPair,
    SimdPermute,
    SimdReduceMinMax,
    SimdReverse,
    SimdExtract,
    SimdNarrow,
    SimdShiftImmediate,
    SimdShiftWiden,
    SimdScalarFloatConvert,
    SimdMoveImmediate,
    SimdFloatMoveImmediate,
    SimdIntegerMinMax,
    SimdIntegerMultiply,
    SimdIntegerAbsNeg,
    SimdIntegerAddSub,
    SimdBitwiseNotReverse,
    SimdCountBits,
    SimdReduceSum,
    SimdCompareZero,
    SimdCompareRegister,
    SimdTestBitsOrEqual,
    SimdLogical,
    SimdMoveToGeneral,
    SimdDuplicateScalar,
    SimdInsertElement,
    SimdDuplicateElement,
    SimdMoveFromGeneral,
    SimdLoadStoreMultiple,
    SimdLoadReplicate,
    SimdLoadStoreLane,
    SimdLoadStore,
    AtomicMemory,
    NeonFallback,
}

#[derive(Clone, Copy, Default)]
struct CacheEntry {
    word: u32,
    opcode: Option<Opcode>,
}

pub(crate) struct OpcodeCache(Vec<CacheEntry>);

impl OpcodeCache {
    pub(crate) fn new() -> Self {
        Self(vec![CacheEntry::default(); CACHE_SIZE])
    }

    #[inline(always)]
    pub(crate) fn decode(&mut self, pc: u64, word: u32) -> Opcode {
        let slot = &mut self.0[(pc as usize >> 2) & (CACHE_SIZE - 1)];
        // The guest can replace JIT code at the same address.
        if slot.word == word
            && let Some(opcode) = slot.opcode
        {
            return opcode;
        }
        let opcode = decode(word);
        *slot = CacheEntry {
            word,
            opcode: Some(opcode),
        };
        opcode
    }
}

#[inline(never)]
pub(crate) fn decode(instruction: u32) -> Opcode {
    use Opcode::*;

    match instruction {
        instruction
            if instruction & 0xbf80_0000 == 0xb900_0000
                || instruction & 0xbfa0_0c00 == 0xb800_0000
                || instruction & 0xbfa0_0400 == 0xb800_0400
                || instruction & 0xbfa0_0c00 == 0xb820_0800
                || instruction & 0xbfff_fc00 == 0xb8bf_c000
                || matches!(instruction & 0xbfff_fc00, 0x889f_fc00 | 0x88df_fc00) =>
        {
            LoadStore
        }
        instruction if instruction & 0x1f80_0000 == 0x1100_0000 => AddSubImmediate,
        instruction if instruction & 0xff00_0010 == 0x5400_0000 => BranchConditional,
        instruction if instruction & 0x7e00_0000 == 0x3400_0000 => CompareBranch,
        instruction if instruction & 0x7c00_0000 == 0x1400_0000 => BranchImmediate,
        instruction
            if instruction & 0xffff_f01f == 0xd503_201f
                || (instruction & 0xffff_f01f == 0xd503_301f
                    && (instruction & 0x0000_00e0) != 0)
                // Prefetches (PRFM immediate, literal, and register, and
                // PRFUM) are hints with no visible effect.
                || instruction & 0xffc0_0000 == 0xf980_0000
                || instruction & 0xff00_0000 == 0xd800_0000
                || instruction & 0xffe0_0c00 == 0xf8a0_0800
                || instruction & 0xffe0_0c00 == 0xf880_0000 =>
        {
            HintOrBarrier
        }
        instruction if instruction & 0xffff_fc1f == 0xd65f_0000 => Return,
        instruction if instruction & 0x1f80_0000 == 0x1200_0000 => LogicalImmediate,
        instruction if instruction & 0x1f00_0000 == 0x0a00_0000 => LogicalShiftedRegister,
        instruction if instruction & 0x5fff_e000 == 0x5ac0_0000 => DataProcessing1Source,
        instruction if instruction & 0x5fe0_0000 == 0x1ac0_0000 => DataProcessing2Source,
        instruction if instruction & 0x1f00_0000 == 0x1b00_0000 => DataProcessing3Source,
        instruction if instruction & 0x3fe0_0410 == 0x3a40_0000 => ConditionalCompare,
        instruction if instruction & 0x3b00_0000 == 0x1800_0000 => LoadLiteral,
        instruction if instruction & 0x3fff_7c00 == 0x085f_7c00 => LoadExclusive,
        instruction if instruction & 0x3fe0_7c00 == 0x0800_7c00 => StoreExclusive,
        instruction if instruction & 0x3fa0_7c00 == 0x08a0_7c00 => CompareAndSwap,
        instruction if instruction & 0x7fa0_0000 == 0x1380_0000 => ExtractRegister,
        instruction if instruction & 0x1f80_0000 == 0x1280_0000 => MoveWide,
        instruction if instruction & 0xffdf_fc1f == 0xd61f_0000 => BranchRegister,
        instruction if instruction & 0x3fe0_0800 == 0x1a80_0000 => ConditionalSelect,
        instruction if instruction & 0x7e00_0000 == 0x3600_0000 => TestBitBranch,
        instruction if instruction & 0x1f00_0000 == 0x1000_0000 => Address,
        instruction if instruction & 0x7e00_0000 == 0x2800_0000 => LoadStorePair,
        // LDPSW: a pair of signed words.
        instruction
            if instruction & 0xfe40_0000 == 0x6840_0000 && (instruction >> 23) & 3 != 0 =>
        {
            LoadStorePair
        }
        instruction if instruction & 0x3e00_0000 == 0x2c00_0000 => SimdLoadStorePair,
        instruction
            if matches!(
                instruction & 0x7f80_0000,
                0x1300_0000 | 0x3300_0000 | 0x5300_0000
            ) =>
        {
            Bitfield
        }
        instruction if instruction & 0x1fe0_0000 == 0x0b20_0000 => AddSubExtendedRegister,
        instruction if instruction & 0x1f20_0000 == 0x0b00_0000 => AddSubShiftedRegister,
        instruction if instruction & 0x1fe0_fc00 == 0x1a00_0000 => AddSubCarry,
        instruction if instruction & 0x3f20_0c00 == 0x1900_0000 => LoadStoreRcpc,
        instruction
            if matches!(
                instruction & 0xffc0_0000,
                0x7900_0000 | 0x7940_0000 | 0x7980_0000 | 0x79c0_0000
            ) || matches!(
                instruction & 0xffe0_0c00,
                0x7800_0000 | 0x7840_0000 | 0x7880_0000 | 0x78c0_0000
            ) || matches!(
                instruction & 0xffe0_0400,
                0x7800_0400 | 0x7840_0400 | 0x7880_0400 | 0x78c0_0400
            ) || matches!(
                instruction & 0xffe0_0c00,
                0x7820_0800 | 0x7860_0800 | 0x78a0_0800 | 0x78e0_0800
            ) || matches!(
                instruction & 0xffff_fc00,
                0x78bf_c000 | 0x489f_fc00 | 0x48df_fc00
            ) =>
        {
            LoadStoreHalfword
        }
        instruction
            if instruction & 0xffc0_0000 == 0x3900_0000
                || instruction & 0xffe0_0c00 == 0x3800_0000
                || instruction & 0xffe0_0400 == 0x3800_0400
                || instruction & 0xffe0_0c00 == 0x3820_0800
                || instruction & 0xffff_fc00 == 0x089f_fc00 =>
        {
            StoreByte
        }
        instruction
            if matches!(instruction & 0xffff_fc00, 0x38bf_c000 | 0x08df_fc00)
                || matches!(
                    instruction & 0xffc0_0000,
                    0x3940_0000 | 0x3980_0000 | 0x39c0_0000
                )
                || matches!(
                    instruction & 0xffe0_0c00,
                    0x3840_0000 | 0x3880_0000 | 0x38c0_0000
                )
                || matches!(
                    instruction & 0xffe0_0400,
                    0x3840_0400 | 0x3880_0400 | 0x38c0_0400
                )
                || matches!(
                    instruction & 0xffe0_0c00,
                    0x3860_0800 | 0x38a0_0800 | 0x38e0_0800
                ) =>
        {
            LoadByte
        }
        instruction
            if instruction & 0xffc0_0000 == 0xb980_0000
                || instruction & 0xffe0_0c00 == 0xb880_0000
                || instruction & 0xffe0_0400 == 0xb880_0400
                || instruction & 0xffe0_0c00 == 0xb8a0_0800 =>
        {
            LoadSignedWord
        }
        instruction if instruction & 0xffa0_1fe0 == 0x1e20_1000 => FloatMoveImmediate,
        instruction if instruction & 0xff20_7c00 == 0x1e20_4000 => Float1Source,
        instruction if instruction & 0xff20_0c00 == 0x1e20_0800 => Float2Source,
        instruction if instruction & 0xff20_fc07 == 0x1e20_2000 => FloatCompare,
        instruction if instruction & 0xff20_0c00 == 0x1e20_0400 => FloatConditionalCompare,
        instruction if instruction & 0xff20_0c00 == 0x1e20_0c00 => FloatConditionalSelect,
        instruction if instruction & 0x7f20_fc00 == 0x1e20_0000 => FloatIntegerConvert,
        instruction if instruction & 0x7f20_0000 == 0x1e00_0000 => FloatFixedPointConvert,
        instruction if instruction & 0x9f20_fc00 == 0x0e20_4400 => SimdVariableShift,
        instruction if instruction & 0xff00_0000 == 0x1f00_0000 => FloatFusedMultiplyAdd,
        instruction
            if matches!(
                instruction & 0xbfa0_fc00,
                0x0e20_d400
                    | 0x0ea0_d400
                    | 0x2e20_dc00
                    | 0x2e20_fc00
                    | 0x0e20_cc00
                    | 0x0ea0_cc00
                    | 0x0e20_f400
                    | 0x0ea0_f400
                    | 0x0e20_c400
                    | 0x0ea0_c400
                    | 0x0e20_e400
                    | 0x2e20_e400
                    | 0x2ea0_e400
            ) =>
        {
            SimdFloat2Source
        }
        instruction
            if matches!(
                instruction & 0xbfbf_fc00,
                0x0ea0_f800 | 0x2ea0_f800 | 0x2ea1_f800
            ) =>
        {
            SimdFloat1Source
        }
        instruction if matches!(instruction & 0xbfbf_fc00, 0x0e21_6800 | 0x0e21_7800) => {
            SimdFloatResize
        }
        instruction if matches!(instruction & 0x9fbf_fc00, 0x0e21_d800 | 0x0ea1_b800) => {
            SimdFloatIntegerConvert
        }
        instruction
            if matches!(
                instruction & 0x9fbf_fc00,
                0x0e21_8800 | 0x0e21_9800 | 0x0ea1_8800 | 0x0ea1_9800
            ) =>
        {
            SimdFloatRound
        }
        instruction
            if (instruction & 0x9f80_f400 == 0x0f80_9000
                || instruction & 0xbf80_b400 == 0x0f80_1000
                || instruction & 0xdf80_f400 == 0x5f80_9000
                || instruction & 0xff80_b400 == 0x5f80_1000) =>
        {
            SimdFloatIndexedMultiply
        }
        instruction
            if matches!(
                instruction & 0xbf00_f400,
                0x0f00_8000 | 0x2f00_0000 | 0x2f00_4000
            ) && matches!((instruction >> 22) & 3, 1 | 2) =>
        {
            SimdIntegerIndexedMultiply
        }
        instruction
            if instruction & 0xffa0_fc00 == 0x7ea0_d400
                || instruction & 0xbfa0_fc00 == 0x2ea0_d400 =>
        {
            SimdFloatAbsoluteDifference
        }
        instruction if instruction & 0xffff_fc00 == 0x5ef1_b800 => SimdScalarAddPair,
        instruction
            if instruction & 0xbf20_8c00 == 0x0e00_0800
                && matches!((instruction >> 12) & 7, 1 | 2 | 3 | 5 | 6 | 7) =>
        {
            SimdPermute
        }
        instruction if instruction & 0x9f3e_fc00 == 0x0e30_a800 => SimdReduceMinMax,
        instruction
            if matches!(
                instruction & 0xbf3f_fc00,
                0x0e20_1800 | 0x2e20_0800 | 0x0e20_0800
            ) =>
        {
            SimdReverse
        }
        instruction if instruction & 0xbfe0_8400 == 0x2e00_0000 => SimdExtract,
        instruction if instruction & 0xbf3f_fc00 == 0x0e21_2800 => SimdNarrow,
        instruction
            if (instruction & 0x0078_0000 != 0
                && matches!(
                    instruction & 0x9f80_fc00,
                    0x0f00_5400 | 0x0f00_0400 | 0x0f00_1400 | 0x0f00_4400
                ))
                || (instruction & 0x0040_0000 != 0
                    && matches!(
                        instruction & 0xdfc0_fc00,
                        0x5f40_5400 | 0x5f40_0400 | 0x5f40_1400 | 0x5f40_4400
                    )) =>
        {
            SimdShiftImmediate
        }
        instruction
            if instruction & 0x9f80_fc00 == 0x0f00_a400 && instruction & 0x0078_0000 != 0 =>
        {
            SimdShiftWiden
        }
        instruction if instruction & 0x8fbf_fc00 == 0x0e21_d800 => SimdScalarFloatConvert,
        instruction
            if instruction & 0x9ff8_0c00 == 0x0f00_0400 && (instruction >> 12) & 15 != 15 =>
        {
            SimdMoveImmediate
        }
        instruction if instruction & 0x9ff8_fc00 == 0x0f00_f400 => SimdFloatMoveImmediate,
        instruction if instruction & 0x9f20_f400 == 0x0e20_6400 => SimdIntegerMinMax,
        instruction
            if matches!(
                instruction & 0xbf20_fc00,
                0x0e20_9c00 | 0x0e20_9400 | 0x2e20_9400
            ) =>
        {
            SimdIntegerMultiply
        }
        instruction if instruction & 0x9f3f_fc00 == 0x0e20_b800 => SimdIntegerAbsNeg,
        instruction if instruction & 0x9f20_fc00 == 0x0e20_8400 => SimdIntegerAddSub,
        instruction
            if instruction & 0xbfff_fc00 == 0x2e20_5800
                || instruction & 0xbfff_fc00 == 0x2e60_5800 =>
        {
            SimdBitwiseNotReverse
        }
        instruction if instruction & 0xbfff_fc00 == 0x0e20_5800 => SimdCountBits,
        instruction
            if instruction & 0x9f3f_fc00 == 0x0e30_3800
                || instruction & 0xbf3f_fc00 == 0x0e31_b800 =>
        {
            SimdReduceSum
        }
        instruction
            if matches!(
                instruction & 0xbf3f_fc00,
                0x0e20_8800 | 0x2e20_8800 | 0x0e20_9800 | 0x2e20_9800 | 0x0e20_a800
            ) =>
        {
            SimdCompareZero
        }
        instruction if instruction & 0x9f20_f400 == 0x0e20_3400 => SimdCompareRegister,
        instruction if instruction & 0x9f20_fc00 == 0x0e20_8c00 => SimdTestBitsOrEqual,
        instruction if instruction & 0x9f20_fc00 == 0x0e20_1c00 => SimdLogical,
        instruction
            if instruction & 0xbfe0_fc00 == 0x0e00_3c00
                || instruction & 0xbfe0_fc00 == 0x0e00_2c00 =>
        {
            SimdMoveToGeneral
        }
        instruction if instruction & 0xffe0_fc00 == 0x5e00_0400 => SimdDuplicateScalar,
        instruction if instruction & 0xffe0_8400 == 0x6e00_0400 => SimdInsertElement,
        instruction if instruction & 0xbfe0_fc00 == 0x0e00_0400 => SimdDuplicateElement,
        instruction
            if instruction & 0xbfe0_fc00 == 0x0e00_0c00
                || instruction & 0xffe0_fc00 == 0x4e00_1c00 =>
        {
            SimdMoveFromGeneral
        }
        instruction
            if instruction & 0xbf20_0000 == 0x0c00_0000
                && (instruction & (1 << 23) != 0 || (instruction >> 16) & 31 == 0) =>
        {
            SimdLoadStoreMultiple
        }
        instruction
            if instruction & 0xbf40_d000 == 0x0d40_c000
                && (instruction & (1 << 23) != 0 || (instruction >> 16) & 31 == 0) =>
        {
            SimdLoadReplicate
        }
        instruction
            if instruction & 0xbf00_0000 == 0x0d00_0000
                && ((instruction >> 14) & 3) != 3
                && (instruction & (1 << 23) != 0 || (instruction >> 16) & 31 == 0) =>
        {
            SimdLoadStoreLane
        }
        instruction
            if instruction & 0x3f00_0000 == 0x3d00_0000
                || instruction & 0x3f20_0c00 == 0x3c00_0000
                || instruction & 0x3f20_0400 == 0x3c00_0400
                || instruction & 0x3f20_0c00 == 0x3c20_0800 =>
        {
            SimdLoadStore
        }
        instruction
            if instruction & 0x3f20_8c00 == 0x3820_0000
                || instruction & 0x3f20_fc00 == 0x3820_8000 =>
        {
            AtomicMemory
        }
        _ => NeonFallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_a_modified_instruction_refreshes_the_cache() {
        let mut cache = OpcodeCache::new();
        let pc = 0x1000;
        assert_eq!(cache.decode(pc, 0xd503_201f), Opcode::HintOrBarrier);
        assert_eq!(cache.decode(pc, 0xd503_201f), Opcode::HintOrBarrier);
        // prfm pldl3keep, [x8]
        assert_eq!(cache.decode(pc + 4, 0xf980_0104), Opcode::HintOrBarrier);
        assert_eq!(cache.decode(pc, 0xd65f_03c0), Opcode::Return);
        assert_eq!(cache.decode(pc, 0), Opcode::NeonFallback);
    }
}
