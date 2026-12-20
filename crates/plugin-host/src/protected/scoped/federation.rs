use super::*;
use Route::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    ActorInbox,
    ActorOutbox,
    RepoInbox,
    Repository,
    Person,
    RepoOutbox,
    PersonInbox,
    Feed,
    Note,
    Activity,
}

fn numeric(id: &str) -> bool {
    id.parse::<i64>()
        .is_ok_and(|v| v > 0 && v.to_string() == id)
}

impl Route {
    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "activitypubInstanceActorInbox" => ActorInbox,
            "activitypubInstanceActorOutbox" => ActorOutbox,
            "activitypubRepositoryInbox" => RepoInbox,
            "activitypubRepository" => Repository,
            "activitypubPerson" => Person,
            "activitypubRepositoryOutbox" => RepoOutbox,
            "activitypubPersonInbox" => PersonInbox,
            "activitypubPersonFeed" => Feed,
            "activitypubPersonActivityNote" => Note,
            "activitypubPersonActivity" => Activity,
            _ => return None,
        })
    }
    pub(super) fn read(self) -> bool {
        !matches!(self, ActorInbox | RepoInbox | PersonInbox)
    }
    fn subject(self, t: &Target) -> String {
        let resource = match self {
            ActorInbox | ActorOutbox => "actor".into(),
            RepoInbox | RepoOutbox | Repository => format!("repository-id/{}", t.account),
            _ => format!("user-id/{}", t.account),
        };
        format!("{}/api/v1/activitypub/{resource}", t.base_url)
    }
    fn url(self, t: &Target) -> String {
        let subject = self.subject(t);
        match self {
            Repository | Person => subject,
            ActorInbox | RepoInbox | PersonInbox => format!("{subject}/inbox"),
            ActorOutbox | RepoOutbox | Feed => format!("{subject}/outbox"),
            Note => format!("{subject}/activities/{}", t.name),
            Activity => format!("{subject}/activities/{}/activity", t.name),
        }
    }
    pub(super) fn request(self, t: &Target, meta: &PublicMeta, host: String) -> Result<Request> {
        ensure!(
            meta.get("actor") == Some(&t.endpoint)
                && t.endpoint
                    .rsplit_once("/api/v1/activitypub/user-id/")
                    .is_some_and(|(_, id)| numeric(id))
                && t.remote() != Some(host.as_str()),
            DENIED
        );
        ensure!(
            if matches!(self, ActorInbox | ActorOutbox) {
                t.account.is_empty()
            } else {
                numeric(&t.account)
            },
            DENIED
        );
        ensure!(
            if matches!(self, Note | Activity) {
                numeric(&t.name)
            } else {
                t.name.is_empty()
            },
            DENIED
        );
        // The pinned server explicitly allows GET only on both outbox routes.
        Ok(Request {
            method: if self.read() { "GET" } else { "POST" },
            url: self.url(t),
            public: Value::Null,
            host,
        })
    }
    pub(super) fn body(self, t: &Target) -> Value {
        let kind = match self {
            ActorInbox => "Announce",
            RepoInbox => "Like",
            PersonInbox => "Follow",
            _ => return Value::Null,
        };
        let mut b = json!({"@context":"https://www.w3.org/ns/activitystreams","type":kind,"actor":t.endpoint,"object":self.subject(t)});
        if self == RepoInbox {
            b["startTime"] =
                json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        }
        if self == PersonInbox {
            b["id"] = json!(format!("{}/follows/{}", t.endpoint, Uuid::new_v4()));
        }
        b
    }
    pub(super) fn rows(self, t: &Target, body: &[u8]) -> Result<Vec<Value>> {
        #[derive(Deserialize)]
        struct Object {
            id: String,
            #[serde(rename = "type")]
            kind: String,
            #[serde(rename = "orderedItems", default)]
            items: Vec<Value>,
        }
        let obj: Object = serde_json::from_slice(body)?;
        ensure!(obj.id == self.url(t), DENIED);
        match self {
            Note | Activity | Repository | Person => {
                ensure!(
                    matches!(
                        (self, obj.kind.as_str()),
                        (Note, "Note")
                            | (Activity, "Create")
                            | (Repository, "Repository")
                            | (Person, "Person")
                    ),
                    DENIED
                );
                Ok(vec![json!({"id":obj.id,"type":obj.kind})])
            }
            ActorOutbox | RepoOutbox | Feed => {
                ensure!(
                    obj.kind == "OrderedCollection" && obj.items.len() <= 1024,
                    DENIED
                );
                obj.items
                    .into_iter()
                    .map(|item| {
                        let id = item
                            .as_str()
                            .or_else(|| item["id"].as_str())
                            .context(DENIED)?;
                        let (actor, number) = id
                            .trim_end_matches("/activity")
                            .rsplit_once("/activities/")
                            .context(DENIED)?;
                        ensure!(
                            forge::root(actor).as_deref() == Some(actor)
                                && numeric(number)
                                && actor
                                    .rsplit_once("/api/v1/activitypub/user-id/")
                                    .is_some_and(|(_, v)| numeric(v))
                                && id.len() <= 2048
                                && !id.ends_with("/activity/activity"),
                            DENIED
                        );
                        Ok(json!({"id":id,"activityId":number}))
                    })
                    .collect()
            }
            _ => anyhow::bail!(DENIED),
        }
    }
    pub(super) fn receipt(self, status: u16, body: &[u8]) -> Result<(Value, Option<SecretFields>)> {
        ensure!(
            !self.read()
                && ((status == 204 && body.is_empty())
                    || (self == PersonInbox
                        && status == 202
                        && serde_json::from_slice::<Value>(body)? == json!({"status":"Accepted"}))),
            UNCERTAIN
        );
        Ok((json!({"status":status}), None))
    }
}
