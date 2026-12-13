use serde_json::Value;
use vim_engine_rs::parity_fuzz::{FAMILIES, generate_case};

/// Cases of seed 1 from the reference generator. Its random draws happen in a fixed order, so a step that draws
/// in another order, or skips a draw, changes every case after it.
#[test]
fn generated_cases_draw_in_the_reference_order() {
    let reference: &[(&str, usize, &str, Option<&str>)] = &[
        ("textobjects", 0, r"gUi'vi`c(ab(<Esc>g~3iB", None),
        ("registers", 5, r#""2gp"1p.."2p..""Xyy"-1P"13dw"#, None),
        (
            "folds",
            0,
            r"1wzFcc)q<Space>r<Esc>1zFzfaBV<CR>zfzfi[b",
            None,
        ),
        ("undo", 3, r"gqgg3Pgui{o<C-h>-<Esc>", None),
        ("mappings", 4, r"ij<F2><Esc>gb1gU2<Up>", None),
        (
            "blocks",
            1,
            r"<C-v>Fkcxabx<Esc><C-v>1$x<C-v>2<Up><Left><C-j>y<Bar>",
            None,
        ),
        (
            "select",
            0,
            r"vj<C-g><Right><End><Home><Esc>gh<Down><Home><Home>)<Esc>gh<Down>foo((<Esc>gq<Up>",
            None,
        ),
        ("combos", 0, r"<lt>14wd{c;-foo1<Esc>", None),
        ("macroundo", 0, r"qbyyg+S1(<Esc>v+1,Xq", None),
        ("shapes", 0, r#""bgwgk"#, None),
        (
            "mapcmds",
            1,
            r"<Tab>:sunmap é<CR>:cnoremap <lt>unique> <lt>F2> <lt>Esc><CR>:smap <lt>silent> jk <lt>F2><CR>/<F2><CR>",
            None,
        ),
        (
            "opts-edit",
            0,
            r"ccq<Space>rq<Space>rq<Space>r<Esc>>>",
            Some(r#"{"expandtab":true,"autoindent":true,"textwidth":10}"#),
        ),
        (
            "opts-edit",
            1,
            r"[(<Space>",
            Some(
                r#"{"tabstop":4,"expandtab":true,"autoindent":true,"textwidth":10,"startofline":true,"ignorecase":true,"smartcase":true}"#,
            ),
        ),
    ];
    for &(family, index, keys, options) in reference {
        let generated = generate_case(family, 1, index).case;
        assert_eq!(generated.keys, keys, "{family} #{index}");
        let options: Option<Value> = options.map(|text| serde_json::from_str(text).unwrap());
        assert_eq!(
            generated.options.map(Value::Object),
            options,
            "{family} #{index}"
        );
    }
}

#[test]
fn a_mappings_case_keeps_the_last_mode_picked_for_a_left_hand_side() {
    let modes: Vec<(String, String)> = generate_case("mappings", 1, 4)
        .case
        .mappings
        .unwrap()
        .into_iter()
        .map(|m| (m.modes, m.lhs))
        .collect();
    let expected = [("n", "gb"), ("x", ","), ("i", "<F2>")];
    assert_eq!(
        modes,
        expected.map(|(modes, lhs)| (modes.to_owned(), lhs.to_owned()))
    );
}

#[test]
fn every_family_generates_a_case() {
    for family in FAMILIES {
        assert!(
            !generate_case(family, 1, 0).case.keys.is_empty(),
            "{family}"
        );
    }
}
