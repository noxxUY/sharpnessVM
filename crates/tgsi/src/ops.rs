//! Opcode table: operand counts.
//!
//! Ported from virglrenderer (src/gallium/auxiliary/tgsi/tgsi_info.c), Copyright 2008 VMware, Inc., MIT licence.

pub(crate) struct OpInfo {
    pub num_dst: u8,
    pub num_src: u8,
    pub is_tex: bool,
    pub is_branch: bool,
}

macro_rules! ops {
    ($($id:ident $name:literal $dst:literal $src:literal $tex:literal $branch:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Op { $($id,)* }

        impl Op {
            pub fn from_name(name: &str) -> Option<Op> {
                match name { $($name => Some(Op::$id),)* _ => None }
            }
            pub fn info(self) -> OpInfo {
                match self {
                    $(Op::$id => OpInfo { num_dst: $dst, num_src: $src, is_tex: $tex == 1, is_branch: $branch == 1 },)*
                }
            }
        }
    };
}

// id, mnemonic, destinations, sources, takes a texture target, may carry a label
ops! {
    Arl "ARL" 1 1 0 0;
    Mov "MOV" 1 1 0 0;
    Lit "LIT" 1 1 0 0;
    Rcp "RCP" 1 1 0 0;
    Rsq "RSQ" 1 1 0 0;
    Exp "EXP" 1 1 0 0;
    Log "LOG" 1 1 0 0;
    Mul "MUL" 1 2 0 0;
    Add "ADD" 1 2 0 0;
    Dp3 "DP3" 1 2 0 0;
    Dp4 "DP4" 1 2 0 0;
    Dst "DST" 1 2 0 0;
    Min "MIN" 1 2 0 0;
    Max "MAX" 1 2 0 0;
    Slt "SLT" 1 2 0 0;
    Sge "SGE" 1 2 0 0;
    Mad "MAD" 1 3 0 0;
    Sub "SUB" 1 2 0 0;
    Lrp "LRP" 1 3 0 0;
    Fma "FMA" 1 3 0 0;
    Sqrt "SQRT" 1 1 0 0;
    Frc "FRC" 1 1 0 0;
    Flr "FLR" 1 1 0 0;
    Round "ROUND" 1 1 0 0;
    Ex2 "EX2" 1 1 0 0;
    Lg2 "LG2" 1 1 0 0;
    Pow "POW" 1 2 0 0;
    Xpd "XPD" 1 2 0 0;
    Abs "ABS" 1 1 0 0;
    Dph "DPH" 1 2 0 0;
    Cos "COS" 1 1 0 0;
    Ddx "DDX" 1 1 0 0;
    Ddy "DDY" 1 1 0 0;
    Kill "KILL" 0 0 0 0;
    Pk2h "PK2H" 1 1 0 0;
    Pk2us "PK2US" 1 1 0 0;
    Pk4b "PK4B" 1 1 0 0;
    Pk4ub "PK4UB" 1 1 0 0;
    Seq "SEQ" 1 2 0 0;
    Sgt "SGT" 1 2 0 0;
    Sin "SIN" 1 1 0 0;
    Sle "SLE" 1 2 0 0;
    Sne "SNE" 1 2 0 0;
    Tex "TEX" 1 2 1 0;
    Txd "TXD" 1 4 1 0;
    Txp "TXP" 1 2 1 0;
    Up2h "UP2H" 1 1 0 0;
    Up2us "UP2US" 1 1 0 0;
    Up4b "UP4B" 1 1 0 0;
    Up4ub "UP4UB" 1 1 0 0;
    Arr "ARR" 1 1 0 0;
    Cal "CAL" 0 0 0 1;
    Ret "RET" 0 0 0 0;
    Ssg "SSG" 1 1 0 0;
    Cmp "CMP" 1 3 0 0;
    Scs "SCS" 1 1 0 0;
    Txb "TXB" 1 2 1 0;
    Fbfetch "FBFETCH" 1 1 0 0;
    Div "DIV" 1 2 0 0;
    Dp2 "DP2" 1 2 0 0;
    Txl "TXL" 1 2 1 0;
    Brk "BRK" 0 0 0 0;
    If "IF" 0 1 0 1;
    Uif "UIF" 0 1 0 1;
    Else "ELSE" 0 0 0 1;
    Endif "ENDIF" 0 0 0 0;
    DdxFine "DDX_FINE" 1 1 0 0;
    DdyFine "DDY_FINE" 1 1 0 0;
    Ceil "CEIL" 1 1 0 0;
    I2f "I2F" 1 1 0 0;
    Not "NOT" 1 1 0 0;
    Trunc "TRUNC" 1 1 0 0;
    Shl "SHL" 1 2 0 0;
    And "AND" 1 2 0 0;
    Or "OR" 1 2 0 0;
    Mod "MOD" 1 2 0 0;
    Xor "XOR" 1 2 0 0;
    Txf "TXF" 1 2 1 0;
    Txq "TXQ" 1 2 1 0;
    Cont "CONT" 0 0 0 0;
    Emit "EMIT" 0 1 0 0;
    Endprim "ENDPRIM" 0 1 0 0;
    Bgnloop "BGNLOOP" 0 0 0 1;
    Bgnsub "BGNSUB" 0 0 0 0;
    Endloop "ENDLOOP" 0 0 0 1;
    Endsub "ENDSUB" 0 0 0 0;
    Txqs "TXQS" 1 1 1 0;
    Resq "RESQ" 1 1 0 0;
    Nop "NOP" 0 0 0 0;
    Fseq "FSEQ" 1 2 0 0;
    Fsge "FSGE" 1 2 0 0;
    Fslt "FSLT" 1 2 0 0;
    Fsne "FSNE" 1 2 0 0;
    Membar "MEMBAR" 0 1 0 0;
    VoteAny "VOTE_ANY" 1 1 0 0;
    VoteAll "VOTE_ALL" 1 1 0 0;
    VoteEq "VOTE_EQ" 1 1 0 0;
    KillIf "KILL_IF" 0 1 0 0;
    End "END" 0 0 0 0;
    Dfma "DFMA" 1 3 0 0;
    F2i "F2I" 1 1 0 0;
    Idiv "IDIV" 1 2 0 0;
    Imax "IMAX" 1 2 0 0;
    Imin "IMIN" 1 2 0 0;
    Ineg "INEG" 1 1 0 0;
    Isge "ISGE" 1 2 0 0;
    Ishr "ISHR" 1 2 0 0;
    Islt "ISLT" 1 2 0 0;
    F2u "F2U" 1 1 0 0;
    U2f "U2F" 1 1 0 0;
    Uadd "UADD" 1 2 0 0;
    Udiv "UDIV" 1 2 0 0;
    Umad "UMAD" 1 3 0 0;
    Umax "UMAX" 1 2 0 0;
    Umin "UMIN" 1 2 0 0;
    Umod "UMOD" 1 2 0 0;
    Umul "UMUL" 1 2 0 0;
    Useq "USEQ" 1 2 0 0;
    Usge "USGE" 1 2 0 0;
    Ushr "USHR" 1 2 0 0;
    Uslt "USLT" 1 2 0 0;
    Usne "USNE" 1 2 0 0;
    Switch "SWITCH" 0 1 0 0;
    Case "CASE" 0 1 0 0;
    Default "DEFAULT" 0 0 0 0;
    Endswitch "ENDSWITCH" 0 0 0 0;
    Sample "SAMPLE" 1 3 0 0;
    SampleI "SAMPLE_I" 1 2 0 0;
    SampleIMs "SAMPLE_I_MS" 1 3 0 0;
    SampleB "SAMPLE_B" 1 4 0 0;
    SampleC "SAMPLE_C" 1 4 0 0;
    SampleCLz "SAMPLE_C_LZ" 1 4 0 0;
    SampleD "SAMPLE_D" 1 5 0 0;
    SampleL "SAMPLE_L" 1 4 0 0;
    Gather4 "GATHER4" 1 3 0 0;
    Sviewinfo "SVIEWINFO" 1 2 0 0;
    SamplePos "SAMPLE_POS" 1 2 0 0;
    SampleInfo "SAMPLE_INFO" 1 2 0 0;
    Uarl "UARL" 1 1 0 0;
    Ucmp "UCMP" 1 3 0 0;
    Iabs "IABS" 1 1 0 0;
    Issg "ISSG" 1 1 0 0;
    Load "LOAD" 1 2 0 0;
    Store "STORE" 1 2 0 0;
    Barrier "BARRIER" 0 0 0 0;
    Atomuadd "ATOMUADD" 1 3 0 0;
    Atomxchg "ATOMXCHG" 1 3 0 0;
    Atomcas "ATOMCAS" 1 4 0 0;
    Atomand "ATOMAND" 1 3 0 0;
    Atomor "ATOMOR" 1 3 0 0;
    Atomxor "ATOMXOR" 1 3 0 0;
    Atomumin "ATOMUMIN" 1 3 0 0;
    Atomumax "ATOMUMAX" 1 3 0 0;
    Atomimin "ATOMIMIN" 1 3 0 0;
    Atomimax "ATOMIMAX" 1 3 0 0;
    Tex2 "TEX2" 1 3 1 0;
    Txb2 "TXB2" 1 3 1 0;
    Txl2 "TXL2" 1 3 1 0;
    ImulHi "IMUL_HI" 1 2 0 0;
    UmulHi "UMUL_HI" 1 2 0 0;
    Tg4 "TG4" 1 3 1 0;
    Lodq "LODQ" 1 2 1 0;
    Ibfe "IBFE" 1 3 0 0;
    Ubfe "UBFE" 1 3 0 0;
    Bfi "BFI" 1 4 0 0;
    Brev "BREV" 1 1 0 0;
    Popc "POPC" 1 1 0 0;
    Lsb "LSB" 1 1 0 0;
    Imsb "IMSB" 1 1 0 0;
    Umsb "UMSB" 1 1 0 0;
    InterpCentroid "INTERP_CENTROID" 1 1 0 0;
    InterpSample "INTERP_SAMPLE" 1 2 0 0;
    InterpOffset "INTERP_OFFSET" 1 2 0 0;
    F2d "F2D" 1 1 0 0;
    D2f "D2F" 1 1 0 0;
    Dabs "DABS" 1 1 0 0;
    Dneg "DNEG" 1 1 0 0;
    Dadd "DADD" 1 2 0 0;
    Dmul "DMUL" 1 2 0 0;
    Dmax "DMAX" 1 2 0 0;
    Dmin "DMIN" 1 2 0 0;
    Dslt "DSLT" 1 2 0 0;
    Dsge "DSGE" 1 2 0 0;
    Dseq "DSEQ" 1 2 0 0;
    Dsne "DSNE" 1 2 0 0;
    Drcp "DRCP" 1 1 0 0;
    Dsqrt "DSQRT" 1 1 0 0;
    Dmad "DMAD" 1 3 0 0;
    Dfrac "DFRAC" 1 1 0 0;
    Dldexp "DLDEXP" 1 2 0 0;
    Dfracexp "DFRACEXP" 2 1 0 0;
    D2i "D2I" 1 1 0 0;
    I2d "I2D" 1 1 0 0;
    D2u "D2U" 1 1 0 0;
    U2d "U2D" 1 1 0 0;
    Drsq "DRSQ" 1 1 0 0;
    Dtrunc "DTRUNC" 1 1 0 0;
    Dceil "DCEIL" 1 1 0 0;
    Dflr "DFLR" 1 1 0 0;
    Dround "DROUND" 1 1 0 0;
    Dssg "DSSG" 1 1 0 0;
    Ddiv "DDIV" 1 2 0 0;
    Clock "CLOCK" 1 0 0 0;
    I64abs "I64ABS" 1 1 0 0;
    I64neg "I64NEG" 1 1 0 0;
    I64ssg "I64SSG" 1 1 0 0;
    I64slt "I64SLT" 1 2 0 0;
    I64sge "I64SGE" 1 2 0 0;
    I64min "I64MIN" 1 2 0 0;
    I64max "I64MAX" 1 2 0 0;
    I64shr "I64SHR" 1 2 0 0;
    I64div "I64DIV" 1 2 0 0;
    I64mod "I64MOD" 1 2 0 0;
    F2i64 "F2I64" 1 1 0 0;
    U2i64 "U2I64" 1 1 0 0;
    I2i64 "I2I64" 1 1 0 0;
    D2i64 "D2I64" 1 1 0 0;
    I642f "I642F" 1 1 0 0;
    I642d "I642D" 1 1 0 0;
    U64add "U64ADD" 1 2 0 0;
    U64mul "U64MUL" 1 2 0 0;
    U64seq "U64SEQ" 1 2 0 0;
    U64sne "U64SNE" 1 2 0 0;
    U64slt "U64SLT" 1 2 0 0;
    U64sge "U64SGE" 1 2 0 0;
    U64min "U64MIN" 1 2 0 0;
    U64max "U64MAX" 1 2 0 0;
    U64shl "U64SHL" 1 2 0 0;
    U64shr "U64SHR" 1 2 0 0;
    U64div "U64DIV" 1 2 0 0;
    U64mod "U64MOD" 1 2 0 0;
    F2u64 "F2U64" 1 1 0 0;
    D2u64 "D2U64" 1 1 0 0;
    U642f "U642F" 1 1 0 0;
    U642d "U642D" 1 1 0 0;
}
