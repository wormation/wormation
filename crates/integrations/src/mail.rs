//! MIME body assembly shared by Send Email and IMAP drafts.

use lettre::{
    Message,
    error::Error,
    message::{MessageBuilder, MultiPart, SinglePart},
};

pub(super) const MAX_BODY_BYTES: usize = 1024 * 1024;

pub(super) enum Content {
    Single(SinglePart),
    Multi(MultiPart),
}

impl Content {
    /// Inline files belong to the HTML part, so they need one.
    pub fn new(
        text: Option<String>,
        html: Option<String>,
        inline: Vec<SinglePart>,
    ) -> Option<Self> {
        let html = html.map(|html| {
            let html = SinglePart::html(html);
            if inline.is_empty() {
                Self::Single(html)
            } else {
                Self::Multi(
                    inline
                        .into_iter()
                        .fold(MultiPart::related().singlepart(html), MultiPart::singlepart),
                )
            }
        });
        match (text.map(SinglePart::plain), html) {
            (Some(text), Some(html)) => Some(Self::Multi(
                html.append_to(MultiPart::alternative().singlepart(text)),
            )),
            (Some(text), None) => Some(Self::Single(text)),
            (None, html) => html,
        }
    }

    pub fn attach(self, files: Vec<SinglePart>) -> Self {
        if files.is_empty() {
            return self;
        }
        let mixed = self.append_to(MultiPart::mixed().build());
        Self::Multi(files.into_iter().fold(mixed, MultiPart::singlepart))
    }

    fn append_to(self, parent: MultiPart) -> MultiPart {
        match self {
            Self::Single(part) => parent.singlepart(part),
            Self::Multi(part) => parent.multipart(part),
        }
    }

    pub fn build(self, builder: MessageBuilder) -> Result<Message, Error> {
        match self {
            Self::Single(part) => builder.singlepart(part),
            Self::Multi(part) => builder.multipart(part),
        }
    }
}
