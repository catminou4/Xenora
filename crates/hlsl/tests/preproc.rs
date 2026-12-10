use xenora_hlsl::preproc::{IncludeResolver, NullIncludes, Preprocessor};

struct Map;
impl IncludeResolver for Map {
    fn resolve(
        &self,
        name: &str,
        _including: &str,
        _system: bool,
    ) -> Result<Option<(String, String)>, String> {
        Ok((name == "common.hlsli").then(|| (name.to_owned(), "#define SCALE 3\n".to_owned())))
    }
}

#[test]
fn macros_conditionals_and_includes() {
    let mut pp = Preprocessor::new(&Map);
    pp.define_object("EXTERNAL", "7");
    let out = pp.preprocess("#include \"common.hlsli\"\n#define CAT2(a,b) a##b\n#define STR(x) #x\n#if defined(EXTERNAL) && (SCALE+1)==4\nint CAT2(va,l)=SCALE;\n#else\n#error bad\n#endif\n", "main.hlsl").unwrap();
    assert!(out.contains("int val=3;"), "{out}");
}

#[test]
fn circular_include_is_bounded() {
    struct Cycle;
    impl IncludeResolver for Cycle {
        fn resolve(
            &self,
            name: &str,
            _including: &str,
            _system: bool,
        ) -> Result<Option<(String, String)>, String> {
            Ok(Some((name.to_owned(), "#include \"x\"\n".into())))
        }
    }
    let mut pp = Preprocessor::new(&Cycle);
    assert!(pp.preprocess("#include \"x\"\n", "main.hlsl").is_err());
}

#[test]
fn missing_include_reports_error() {
    let mut pp = Preprocessor::new(&NullIncludes);
    assert!(pp.preprocess("#include <missing>\n", "main.hlsl").is_err());
}
