//! What Outlook calls its default folders, in English and in other languages.
//!
//! Outlook names the folders it creates in the language it was running in, and nothing
//! on an OST's folder says "this is the Inbox" except that name and the order the folder
//! was created in. The names here are the ones Outlook itself uses. A language that is
//! missing costs a folder icon and at worst a shortcut, never mail: conversion finds the
//! mailbox by its structure first (see `ostfix`) and only asks here second.

use crate::model::FolderKind;

const INBOX: &[&str] = &[
    "inbox",
    "posteingang",
    "boîte de réception",
    "posta in arrivo",
    "bandeja de entrada",
    "caixa de entrada",
    "postvak in",
    "inkorgen",
    "indbakke",
    "innboks",
    "saapuneet",
    "skrzynka odbiorcza",
    "doručená pošta",
    "beérkezett üzenetek",
    "gelen kutusu",
    "входящие",
    "εισερχόμενα",
    "受信トレイ",
    "收件箱",
    "收件匣",
    "받은 편지함",
];
const OUTBOX: &[&str] = &[
    "outbox",
    "postausgang",
    "boîte d'envoi",
    "posta in uscita",
    "bandeja de salida",
    "caixa de saída",
    "postvak uit",
    "utkorgen",
    "udbakke",
    "utboks",
    "lähtevät",
    "skrzynka nadawcza",
    "pošta k odeslání",
    "postázandó üzenetek",
    "giden kutusu",
    "исходящие",
    "εξερχόμενα",
    "送信トレイ",
    "发件箱",
    "寄件匣",
    "보낼 편지함",
];
const SENT: &[&str] = &[
    "sent items",
    "sent",
    "gesendete elemente",
    "gesendete objekte",
    "éléments envoyés",
    "posta inviata",
    "elementos enviados",
    "itens enviados",
    "verzonden items",
    "skickat",
    "sendt post",
    "sendte elementer",
    "lähetetyt",
    "elementy wysłane",
    "odeslaná pošta",
    "elküldött elemek",
    "gönderilmiş öğeler",
    "отправленные",
    "απεσταλμένα",
    "送信済みアイテム",
    "已发送邮件",
    "寄件備份",
    "보낸 편지함",
];
const DELETED: &[&str] = &[
    "deleted items",
    "trash",
    "gelöschte elemente",
    "gelöschte objekte",
    "éléments supprimés",
    "posta eliminata",
    "elementos eliminados",
    "itens excluídos",
    "itens eliminados",
    "verwijderde items",
    "borttaget",
    "slettet post",
    "slettede elementer",
    "poistetut",
    "elementy usunięte",
    "odstraněná pošta",
    "törölt elemek",
    "silinmiş öğeler",
    "удаленные",
    "διαγραμμένα",
    "削除済みアイテム",
    "已删除邮件",
    "刪除的郵件",
    "지운 편지함",
];
const DRAFTS: &[&str] = &[
    "drafts",
    "entwürfe",
    "brouillons",
    "bozze",
    "borradores",
    "rascunhos",
    "concepten",
    "utkast",
    "kladder",
    "luonnokset",
    "wersje robocze",
    "koncepty",
    "piszkozatok",
    "taslaklar",
    "черновики",
    "πρόχειρα",
    "下書き",
    "草稿",
    "임시 보관함",
];
const JUNK: &[&str] = &[
    "junk e-mail",
    "junk email",
    "junk-e-mail",
    "junk",
    "spam",
    "courrier indésirable",
    "posta indesiderata",
    "correo no deseado",
    "lixo eletrônico",
    "ongewenste e-mail",
];

/// The role a folder's name gives away, in any language listed here.
pub fn kind_of(name: &str) -> Option<FolderKind> {
    let name = name.trim().to_lowercase().replace('\u{2019}', "'");
    let is = |list: &[&str]| list.contains(&name.as_str());
    if is(INBOX) {
        Some(FolderKind::Inbox)
    } else if is(OUTBOX) {
        Some(FolderKind::Outbox)
    } else if is(SENT) {
        Some(FolderKind::SentItems)
    } else if is(DELETED) {
        Some(FolderKind::DeletedItems)
    } else if is(DRAFTS) {
        Some(FolderKind::Drafts)
    } else if is(JUNK) {
        Some(FolderKind::JunkEmail)
    } else {
        match name.as_str() {
            "archive" => Some(FolderKind::Archive),
            "calendar" => Some(FolderKind::Calendar),
            "contacts" => Some(FolderKind::Contacts),
            "tasks" => Some(FolderKind::Tasks),
            "notes" => Some(FolderKind::Notes),
            "journal" => Some(FolderKind::Journal),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_folders_are_recognised_in_other_languages() {
        for (name, kind) in [
            ("Inbox", FolderKind::Inbox),
            ("Posteingang", FolderKind::Inbox),
            ("Posta in arrivo", FolderKind::Inbox),
            ("Postvak IN", FolderKind::Inbox),
            ("ВХОДЯЩИЕ", FolderKind::Inbox),
            ("Boîte d\u{2019}envoi", FolderKind::Outbox),
            ("Éléments envoyés", FolderKind::SentItems),
            ("Gelöschte Elemente", FolderKind::DeletedItems),
            ("Entwürfe", FolderKind::Drafts),
            ("下書き", FolderKind::Drafts),
            ("Junk E-mail", FolderKind::JunkEmail),
        ] {
            assert_eq!(kind_of(name), Some(kind), "{name}");
        }
        assert_eq!(kind_of("Projects"), None);
        assert_eq!(kind_of(""), None);
    }

    /// One name must never stand for two roles, or Sent Items could be linked as the
    /// folder Outlook empties on exit.
    #[test]
    fn no_name_means_two_things() {
        let lists = [INBOX, OUTBOX, SENT, DELETED, DRAFTS, JUNK];
        let mut seen = std::collections::HashSet::new();
        for name in lists.iter().flat_map(|l| l.iter()) {
            assert!(seen.insert(*name), "{name} is listed twice");
            assert_eq!(*name, name.to_lowercase(), "{name} must be lower case");
        }
    }
}
