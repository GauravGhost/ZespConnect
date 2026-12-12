//! Spots taps that spend money or destroy data, so an automation asks the user before making them.
//! Labels only: an icon-only button slips past, which is why a package deny list is planned too.

/// Matched as whole words in spaced scripts, and as substrings in scripts written without spaces.
/// Words that are common in harmless taps (send, delete, subscribe) are left out on purpose.
const RISKY: &[&str] = &[
    // English
    "pay",
    "pay now",
    "buy",
    "buy now",
    "purchase",
    "place order",
    "checkout",
    "check out",
    "confirm payment",
    "transfer",
    "send money",
    "delete account",
    "close account",
    "uninstall",
    "factory reset",
    "erase all data",
    // Spanish and Portuguese
    "pagar",
    "comprar",
    "transferir",
    "eliminar cuenta",
    "excluir conta",
    // French
    "payer",
    "acheter",
    "virement",
    "supprimer le compte",
    // German
    "bezahlen",
    "kaufen",
    "jetzt kaufen",
    "überweisen",
    "konto löschen",
    // Indonesian
    "bayar",
    "beli",
    // Hindi
    "भुगतान",
    "खरीदें",
    // Chinese
    "支付",
    "付款",
    "购买",
    "转账",
    // Japanese
    "購入",
    "支払",
    // Korean
    "결제",
    "구매",
];

/// The risky phrase `label` contains, if any.
pub fn risky(label: &str) -> Option<&'static str> {
    let lower = label.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    RISKY.iter().copied().find(|phrase| {
        if is_latin(phrase) {
            contains_words(&words, phrase)
        } else {
            lower.contains(phrase)
        }
    })
}

/// Other scripts either have no spaces or use combining marks that would split words.
fn is_latin(phrase: &str) -> bool {
    phrase
        .chars()
        .all(|c| c.is_ascii() || ('\u{00C0}'..='\u{024F}').contains(&c))
}

fn contains_words(words: &[&str], phrase: &str) -> bool {
    let needle: Vec<&str> = phrase.split(' ').collect();
    words
        .windows(needle.len())
        .any(|window| window == needle.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_spending_and_destructive_labels() {
        assert_eq!(risky("Pay now"), Some("pay"));
        assert_eq!(risky("PLACE ORDER · ₹499"), Some("place order"));
        assert_eq!(risky("Delete account"), Some("delete account"));
        assert_eq!(risky("Jetzt kaufen"), Some("kaufen"));
        assert_eq!(risky("Konto löschen"), Some("konto löschen"));
        assert_eq!(risky("立即支付"), Some("支付"));
        assert_eq!(risky("अभी खरीदें"), Some("खरीदें"));
    }

    #[test]
    fn leaves_everyday_labels_alone() {
        assert_eq!(risky("Like"), None);
        assert_eq!(risky("Payment methods history"), None, "whole words only");
        assert_eq!(risky("Delete message"), None);
        assert_eq!(risky("Buyer protection info"), None);
        assert_eq!(risky(""), None);
    }
}
