// Mach-O fields for the ARM64 iOS Simulator executable fixture.
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const PLATFORM_IOS_SIMULATOR: u32 = 7;
const LC_SYMTAB: u32 = 2;
const LC_DYSYMTAB: u32 = 0xb;
const S_SYMBOL_STUBS: u32 = 8;
const LC_SEGMENT_64: u32 = 0x19;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_MAIN: u32 = 0x8000_0028;

pub fn import_fixture(name: &str) -> Vec<u8> {
    const ENTRY: u32 = 32 + 152 + 24 + 24 + 24 + 80;
    const STUB: u32 = ENTRY + 32;
    const TEXT_END: u32 = STUB + 12;
    const STRINGS: u32 = TEXT_END + 16 + 4;
    let mut words = vec![0xfeed_facf, CPU_TYPE_ARM64, 0, 2, 5, ENTRY - 32, 0, 0];
    words.extend([LC_SEGMENT_64, 152, 0x4554_5f5f, 0x5458, 0, 0]);
    words.extend([0, 1, 4096, 0, 0, 0, TEXT_END, 0, 5, 5, 1, 0]);
    words.extend([0x7473_5f5f, 0x0073_6275, 0, 0, 0x4554_5f5f, 0x5458, 0, 0]);
    words.extend([STUB, 1, 12, 0, STUB, 2, 0, 0, S_SYMBOL_STUBS, 0, 12, 0]);
    words.extend([LC_BUILD_VERSION, 24, PLATFORM_IOS_SIMULATOR, 0, 0, 0]);
    words.extend([LC_MAIN, 24, ENTRY, 0, 0, 0]);
    words.extend([LC_SYMTAB, 24, TEXT_END, 1, STRINGS, name.len() as u32 + 2]);
    let mut dynamic = [0; 20];
    dynamic[0] = LC_DYSYMTAB;
    dynamic[1] = 80;
    dynamic[14] = TEXT_END + 16;
    dynamic[15] = 1;
    words.extend(dynamic);
    words.extend([
        0xd100_43ff, // sub sp, sp, #16
        0xf900_07fe, // str x30, [sp, #8]
        0xd280_0000, // mov x0, #0
        0xd100_a800, // sub x0, x0, #42
        0x9400_0004, // bl to stub
        0xf940_07fe, // ldr x30, [sp, #8]
        0x9100_43ff, // add sp, sp, #16
        0xd65f_03c0, // ret
        0,
        0,
        0, // import stub body handled by Ycode
        1,
        1,
        0,
        0, // nlist_64: string index 1, external undefined symbol
        0, // indirect index into nlist_64
    ]);
    let mut image: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    image.push(0);
    image.extend_from_slice(name.as_bytes());
    image.push(0);
    image
}
