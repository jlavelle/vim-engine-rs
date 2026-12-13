use std::sync::{LazyLock, RwLock};

use indexmap::IndexMap;

#[allow(clippy::invisible_characters)]
const RFC1345: &str = r#"
NS  !I¡ Ct¢ Pd£ Cu¤ Ye¥ BB¦ SE§ ':¨ Co© -aª <<« NO¬ --­ Rg® 'm¯
DG° +-± 2S² 3S³ ''´ Myµ PI¶ .M· ',¸ 1S¹ -oº >>» 14¼ 12½ 34¾ ?I¿
A!À A'Á A>Â A?Ã A:Ä AAÅ AEÆ C,Ç E!È E'É E>Ê E:Ë I!Ì I'Í I>Î I:Ï
D-Ð N?Ñ O!Ò O'Ó O>Ô O?Õ O:Ö *X× O/Ø U!Ù U'Ú U>Û U:Ü Y'Ý THÞ ssß
a!à a'á a>â a?ã a:ä aaå aeæ c,ç e!è e'é e>ê e:ë i!ì i'í i>î i:ï
d-ð n?ñ o!ò o'ó o>ô o?õ o:ö -:÷ o/ø u!ù u'ú u>û u:ü y'ý thþ y:ÿ
A-Ā a-ā A(Ă a(ă A;Ą a;ą C'Ć c'ć C>Ĉ c>ĉ C.Ċ c.ċ C<Č c<č D<Ď d<ď D/Đ d/đ
E-Ē e-ē E(Ĕ e(ĕ E.Ė e.ė E;Ę e;ę E<Ě e<ě G>Ĝ g>ĝ G(Ğ g(ğ G.Ġ g.ġ G,Ģ g,ģ
H>Ĥ h>ĥ H/Ħ h/ħ I?Ĩ i?ĩ I-Ī i-ī I(Ĭ i(ĭ I;Į i;į I.İ i.ı IJĲ ijĳ J>Ĵ j>ĵ
K,Ķ k,ķ L'Ĺ l'ĺ L,Ļ l,ļ L<Ľ l<ľ L/Ł l/ł N'Ń n'ń N,Ņ n,ņ N<Ň n<ň NGŊ ngŋ
O-Ō o-ō O(Ŏ o(ŏ O"Ő o"ő OEŒ oeœ R'Ŕ r'ŕ R,Ŗ r,ŗ R<Ř r<ř S'Ś s'ś S>Ŝ s>ŝ
S,Ş s,ş S<Š s<š T,Ţ t,ţ T<Ť t<ť T/Ŧ t/ŧ U?Ũ u?ũ U-Ū u-ū U(Ŭ u(ŭ U0Ů u0ů
U"Ű u"ű U;Ų u;ų W>Ŵ w>ŵ Y>Ŷ y>ŷ Y:Ÿ Z'Ź z'ź Z.Ż z.ż Z<Ž z<ž
A*Α B*Β G*Γ D*Δ E*Ε Z*Ζ Y*Η H*Θ I*Ι K*Κ L*Λ M*Μ N*Ν C*Ξ O*Ο P*Π R*Ρ S*Σ
T*Τ U*Υ F*Φ X*Χ Q*Ψ W*Ω a*α b*β g*γ d*δ e*ε z*ζ y*η h*θ i*ι k*κ l*λ m*μ
n*ν c*ξ o*ο p*π r*ρ *sς s*σ t*τ u*υ f*φ x*χ q*ψ w*ω
-N– -M— '6‘ '9’ .9‚ 9'‛ "6“ "9” :9„ 9"‟ /-† /=‡ ..‥ ,.… %0‰ 1'′ 2'″ 3'‴ <1‹ >1›
Eu€ =e€ TM™
<-← -!↑ ->→ -v↓ <>↔ UD↕ <=⇐ =>⇒ ==⇔
FA∀ dP∂ TE∃ /0∅ DE∆ NB∇ (-∈ -)∋ *P∏ +Z∑ -2− -+∓ *-∗ Ob∘ Sb∙ RT√ 0(∝ 00∞ -L∟ -V∠
PP∥ AN∧ OR∨ (U∩ )U∪ In∫ DI∬ Io∮ .:∴ :.∵ ?1∼ ?-≃ ?=≅ ?2≈ !=≠ =3≡ =<≤ >=≥ <*≪ *>≫
!<≮ !>≯ (C⊂ )C⊃ (_⊆ )_⊇ -T⊥ .P⋅
13⅓ 23⅔ 15⅕ 25⅖ 35⅗ 45⅘ 16⅙ 56⅚ 18⅛ 38⅜ 58⅝ 78⅞
0S⁰ 4S⁴ 5S⁵ 6S⁶ 7S⁷ 8S⁸ 9S⁹ +S⁺ -S⁻ =S⁼ (S⁽ )S⁾ nSⁿ
0s₀ 1s₁ 2s₂ 3s₃ 4s₄ 5s₅ 6s₆ 7s₇ 8s₈ 9s₉ +s₊ -s₋ =s₌ (s₍ )s₎
hh─ HH━ vv│ VV┃ dr┌ dl┐ ur└ ul┘ vr├ vl┤ dh┬ uh┴ vh┼
OK✓ XX✗
"#;

static TABLE: LazyLock<RwLock<IndexMap<(char, char), char>>> = LazyLock::new(|| {
    let mut map = IndexMap::new();
    for entry in RFC1345.split([' ', '\n']) {
        if entry.is_empty() {
            continue;
        }
        let mut chars = entry.chars();
        if let (Some(a), Some(b), Some(val)) = (chars.next(), chars.next(), chars.next()) {
            map.insert((a, b), val);
        }
    }
    RwLock::new(map)
});

/// The character for digraph `a` `b`, falling back to `b` `a` as Vim does.
pub fn digraph(a: char, b: char) -> Option<char> {
    let table = TABLE.read().expect("digraph table lock poisoned");
    table
        .get(&(a, b))
        .copied()
        .or_else(|| table.get(&(b, a)).copied())
}

/// Convenience lookup taking string slices (first character of each).
pub fn digraph_str(a: &str, b: &str) -> Option<char> {
    let mut ca = a.chars();
    let mut cb = b.chars();
    let (Some(a1), None) = (ca.next(), ca.next()) else {
        return None;
    };
    let (Some(b1), None) = (cb.next(), cb.next()) else {
        return None;
    };
    digraph(a1, b1)
}

/// Every digraph as `(code, char)`, built-ins first, in the order `:digraphs` lists them.
pub fn digraph_table() -> Vec<(String, char)> {
    let table = TABLE.read().expect("digraph table lock poisoned");
    table
        .iter()
        .map(|(&(a, b), &v)| {
            let mut s = String::with_capacity(a.len_utf8() + b.len_utf8());
            s.push(a);
            s.push(b);
            (s, v)
        })
        .collect()
}

/// Defines or redefines a digraph, as `:digraphs {char1}{char2} {number}` does.
pub fn add_digraph(code: &str, ch: &str) -> Result<(), String> {
    let mut cc = code.chars();
    let (Some(a), Some(b), None) = (cc.next(), cc.next(), cc.next()) else {
        return Err(format!(
            "E1214: Digraph must be just two characters: {code}"
        ));
    };
    let mut vc = ch.chars();
    let (Some(v), None) = (vc.next(), vc.next()) else {
        return Err(format!("E1215: Digraph must be one character: {ch}"));
    };
    let mut table = TABLE.write().expect("digraph table lock poisoned");
    table.insert((a, b), v);
    Ok(())
}
