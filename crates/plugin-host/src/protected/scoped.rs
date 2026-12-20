//! Reviewed Forgejo 17 profiles. Only entries in this table are routable.
use super::*;
use Op::*;
use Scope::*;
mod federation;
use federation::Route;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    User,
    Org,
    Repo,
    Admin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Secret,
    Issue,
    Tokens,
    Register,
    Declare,
    RegistrationToken,
    LegacyToken,
    Enroll,
    Hooks,
    Hook,
    CreateHook,
    EditHook,
    GitHooks,
    GitHook,
    EditGitHook,
    CreateAccount,
    EditAccount,
    Mirrors,
    Mirror,
    AddMirror,
    Migrate,
    CreateClient,
    UpdateClient,
    CheckClient,
    Job,
    Challenge,
    VerifyKey,
    Federation(Route),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Profile {
    scope: Scope,
    op: Op,
}

impl Profile {
    pub fn parse(name: &str) -> Option<Self> {
        let (scope, op) = match name {
            n if n.starts_with("activitypub") => (User, Federation(Route::parse(n)?)),
            "getActionsRun" => (User, Job),
            "getVerificationToken" => (User, Challenge),
            "userVerifyGPGKey" => (User, VerifyKey),
            "userCreateOAuth2Application" => (User, CreateClient),
            "userUpdateOAuth2Application" => (User, UpdateClient),
            "verifyOAuthClient" => (User, CheckClient),
            "updateUserSecret" => (User, Secret),
            "updateOrgSecret" => (Org, Secret),
            "adminCreateUserAccessToken" => (Admin, Issue),
            "adminListUserAccessTokens" => (Admin, Tokens),
            "userGetTokens" => (User, Tokens),
            "registerAdminRunner" => (Admin, Register),
            "registerOrgRunner" => (Org, Register),
            "registerUserRunner" => (User, Register),
            "declareAdminRunner" => (Admin, Declare),
            "declareOrgRunner" => (Org, Declare),
            "declareUserRunner" => (User, Declare),
            "adminGetRegistrationToken" => (Admin, LegacyToken),
            "adminGetRunnerRegistrationToken" => (Admin, RegistrationToken),
            "orgGetRunnerRegistrationToken" => (Org, RegistrationToken),
            "repoGetRunnerRegistrationToken" => (Repo, RegistrationToken),
            "userGetRunnerRegistrationToken" => (User, RegistrationToken),
            "enrollAdminRunner" => (Admin, Enroll),
            "enrollOrgRunner" => (Org, Enroll),
            "enrollRepoRunner" => (Repo, Enroll),
            "enrollUserRunner" => (User, Enroll),
            "adminListHooks" => (Admin, Hooks),
            "adminGetHook" => (Admin, Hook),
            "adminCreateHook" => (Admin, CreateHook),
            "adminEditHook" => (Admin, EditHook),
            "orgListHooks" => (Org, Hooks),
            "orgGetHook" => (Org, Hook),
            "orgCreateHook" => (Org, CreateHook),
            "orgEditHook" => (Org, EditHook),
            "repoListHooks" => (Repo, Hooks),
            "repoGetHook" => (Repo, Hook),
            "repoCreateHook" => (Repo, CreateHook),
            "repoEditHook" => (Repo, EditHook),
            "userListHooks" => (User, Hooks),
            "userGetHook" => (User, Hook),
            "userCreateHook" => (User, CreateHook),
            "userEditHook" => (User, EditHook),
            "repoListGitHooks" => (Repo, GitHooks),
            "repoGetGitHook" => (Repo, GitHook),
            "repoEditGitHook" => (Repo, EditGitHook),
            "adminCreateUser" => (Admin, CreateAccount),
            "adminEditUser" => (Admin, EditAccount),
            "repoListPushMirrors" => (Repo, Mirrors),
            "repoGetPushMirrorByRemoteName" => (Repo, Mirror),
            "repoAddPushMirror" => (Repo, AddMirror),
            "repoMigrate" => (Repo, Migrate),
            _ => return None,
        };
        Some(Self { scope, op })
    }

    pub fn auth(self) -> &'static str {
        match (self.scope, self.op) {
            (_, Federation(_)) => "forgejoActor",
            (_, Job) => "forgejoJob",
            (User, Tokens) => "httpBasic",
            (_, Declare) => "forgejoRunner",
            (_, Enroll) => "forgejoRegistration",
            (_, CheckClient) => "forgejoOAuthClient",
            _ => "forgejoApi",
        }
    }
    pub fn group(self) -> &'static str {
        match self.op {
            Secret => "secret",
            Issue => "issue",
            Tokens => "tokens",
            Register => "register",
            Declare => "declare",
            RegistrationToken | LegacyToken => "registration",
            Enroll => "enroll",
            Hook | Hooks => "hooks",
            CreateHook | EditHook => "webhook",
            GitHook | GitHooks => "git",
            EditGitHook => "script",
            CreateAccount | EditAccount => "account",
            Mirrors | Mirror => "mirrors",
            AddMirror => "mirror",
            Migrate => "import",
            CreateClient | UpdateClient => "oauth",
            CheckClient => "introspect",
            Job => "job",
            Challenge => "challenge",
            VerifyKey => "proof",
            Federation(route) => {
                if route.read() {
                    "actorRead"
                } else {
                    "inbox"
                }
            }
        }
    }
    pub fn input(self) -> bool {
        matches!(
            self.op,
            Secret
                | CreateHook
                | EditHook
                | EditGitHook
                | CreateAccount
                | EditAccount
                | AddMirror
                | Migrate
                | VerifyKey
        )
    }
    pub fn capture(self) -> bool {
        matches!(
            self.op,
            Issue
                | Register
                | RegistrationToken
                | LegacyToken
                | Enroll
                | CreateClient
                | UpdateClient
                | Challenge
        )
    }
    pub fn read(self) -> bool {
        if let Federation(route) = self.op {
            return route.read();
        }
        matches!(
            self.op,
            Tokens | Hooks | Hook | GitHooks | GitHook | Mirrors | Mirror | Job
        )
    }
    pub fn signing(self) -> bool {
        matches!(self.op, Federation(_))
    }
    pub fn activity(self, t: &Target) -> Value {
        match self.op {
            Federation(route) => route.body(t),
            _ => Value::Null,
        }
    }
    pub fn consume(self) -> bool {
        matches!(self.op, Declare | Enroll | CheckClient | VerifyKey)
    }
    pub fn challenge(self) -> bool {
        self.op == Challenge
    }
    pub fn proof(self) -> bool {
        self.op == VerifyKey
    }
    pub fn check_client(self) -> bool {
        self.op == CheckClient
    }
    pub fn declare(self) -> bool {
        self.op == Declare
    }
    pub fn enroll(self) -> bool {
        self.op == Enroll
    }
    pub fn issuers(self) -> &'static [&'static str] {
        match (self.op, self.scope) {
            (CheckClient, _) => &["userCreateOAuth2Application", "userUpdateOAuth2Application"],
            (Declare, User) => &["registerUserRunner", "enrollUserRunner"],
            (Declare, Org) => &["registerOrgRunner", "enrollOrgRunner"],
            (Declare, Admin) => &["registerAdminRunner", "enrollAdminRunner"],
            (Enroll, User) => &["userGetRunnerRegistrationToken"],
            (Enroll, Repo) => &["repoGetRunnerRegistrationToken"],
            (Enroll, Org) => &["orgGetRunnerRegistrationToken"],
            (Enroll, Admin) => &[
                "adminGetRunnerRegistrationToken",
                "adminGetRegistrationToken",
            ],
            _ => &[],
        }
    }
    pub fn endpoint(self) -> bool {
        matches!(
            self.op,
            CreateHook
                | EditHook
                | AddMirror
                | Migrate
                | CreateClient
                | UpdateClient
                | Federation(_)
        )
    }
    fn scope_name(self) -> &'static str {
        match self.scope {
            User => "user",
            Org => "organization",
            Admin => "instance",
            Repo => "repository",
        }
    }
    pub fn destination(self, t: &Target, meta: &mut PublicMeta) -> &'static str {
        if self.challenge() {
            meta.insert("keyId".into(), t.name.clone());
            return "forgejoGpgChallenge";
        }
        if matches!(self.op, CreateClient | UpdateClient) {
            meta.insert("name".into(), t.name.clone());
            meta.insert("redirectUri".into(), t.endpoint.clone());
            return "forgejoOAuthClient";
        }
        if self.op == Issue {
            meta.insert("account".into(), t.account.clone());
            meta.insert("scopes".into(), t.scopes.join(","));
            return "forgejoApi";
        }
        meta.insert("scope".into(), self.scope_name().into());
        meta.insert("owner".into(), t.owner.clone());
        meta.insert("repo".into(), t.repo.clone());
        meta.insert("name".into(), t.name.clone());
        if matches!(self.op, RegistrationToken | LegacyToken) {
            "forgejoRegistration"
        } else {
            "forgejoRunner"
        }
    }

    pub(super) fn request(
        self,
        t: &Target,
        meta: &PublicMeta,
        root: &str,
        host: String,
    ) -> Result<Request> {
        let name = &t.name;
        let account = &t.account;
        ensure!(
            if self.proof() {
                t.challenge
                    .parse::<Uuid>()
                    .is_ok_and(|v| v.to_string() == t.challenge)
            } else {
                t.challenge.is_empty()
            },
            DENIED
        );
        ensure!(
            if self.scope == Repo || self.scope == Org {
                identifier(&t.owner)
            } else {
                t.owner.is_empty()
            },
            DENIED
        );
        ensure!(
            if self.scope == Repo {
                identifier(&t.repo)
            } else {
                t.repo.is_empty()
            },
            DENIED
        );
        ensure!(
            if self.signing() {
                true
            } else if self.op == UpdateClient {
                account
                    .parse::<i64>()
                    .is_ok_and(|n| n > 0 && n.to_string() == *account)
            } else if matches!(
                self.op,
                Issue | Tokens | CreateAccount | EditAccount | AddMirror | Migrate
            ) {
                identifier(account)
            } else {
                account.is_empty()
            },
            DENIED
        );
        ensure!(
            if self.op == Issue {
                t.scopes
                    .iter()
                    .any(|s| s == "read:user" || s == "write:user")
            } else {
                t.scopes.is_empty()
            },
            DENIED
        );
        ensure!(
            if self.op == CreateAccount {
                t.email.len() <= 254
                    && t.email.split_once('@').is_some_and(|(local, domain)| {
                        identifier(local) && identifier(domain) && domain.contains('.')
                    })
            } else {
                t.email.is_empty()
            },
            DENIED
        );
        ensure!(
            if self.endpoint() {
                forge::root(&t.endpoint).as_ref() == Some(&t.endpoint)
                    && reqwest::Url::parse(&t.endpoint)?
                        .domain()
                        .is_some_and(|host| {
                            host.contains('.')
                                && !host.ends_with(".localhost")
                                && !host.ends_with(".local")
                        })
            } else {
                t.endpoint.is_empty()
            },
            DENIED
        );
        let pages = matches!(self.op, Tokens | Hooks | Mirrors);
        ensure!(
            pages && t.page <= 100000 && t.limit <= 50 || t.page == 0 && t.limit == 0,
            DENIED
        );
        let query = match (t.page, t.limit) {
            (0, 0) => String::new(),
            (p, 0) => format!("?page={p}"),
            (0, l) => format!("?limit={l}"),
            (p, l) => format!("?page={p}&limit={l}"),
        };
        let scope = match self.scope {
            Admin => format!("{root}/admin"),
            User => format!("{root}/user"),
            Org => format!("{root}/orgs/{}", t.owner),
            Repo => format!("{root}/repos/{}/{}", t.owner, t.repo),
        };
        let id = || {
            name.parse::<i64>()
                .is_ok_and(|v| v > 0 && v.to_string() == *name)
        };
        ensure!(
            match self.op {
                Secret =>
                    identifier(name)
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
                Issue | Register | Declare | Enroll | RegistrationToken | LegacyToken | Mirror
                | CreateClient | UpdateClient | CheckClient => identifier(name),
                Hook | EditHook => id(),
                Federation(_) => true, // Validated with the concrete route.
                Challenge | VerifyKey =>
                    name.len() == 16
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase()),
                GitHook | EditGitHook => git_name(name),
                _ => name.is_empty(),
            },
            DENIED
        );
        if self.check_client() {
            ensure!(meta.get("name") == Some(name), DENIED);
        } else if self.consume() && !self.proof() {
            ensure!(
                meta.get("scope").map(String::as_str) == Some(self.scope_name())
                    && meta.get("owner") == Some(&t.owner)
                    && meta.get("repo") == Some(&t.repo)
                    && meta.get("name") == Some(name),
                DENIED
            );
        }
        let (method, url, public) = match self.op {
            Federation(route) => return route.request(t, meta, host),
            Job => ("GET", format!("{root}/actions/run"), Value::Null),
            Challenge => ("GET", format!("{scope}/gpg_key_token"), Value::Null),
            VerifyKey => (
                "POST",
                format!("{scope}/gpg_key_verify"),
                json!({"key_id":name}),
            ),
            CreateClient | UpdateClient => {
                let body =
                    json!({"name":name,"confidential_client":true,"redirect_uris":[t.endpoint]});
                if self.op == CreateClient {
                    ("POST", format!("{scope}/applications/oauth2"), body)
                } else {
                    (
                        "PATCH",
                        format!("{scope}/applications/oauth2/{account}"),
                        body,
                    )
                }
            }
            CheckClient => (
                "POST",
                format!("{}/login/oauth/introspect", t.base_url),
                Value::Null,
            ),
            Secret => ("PUT", format!("{scope}/actions/secrets/{name}"), json!({})),
            Issue => {
                valid_scopes(&t.scopes)?;
                (
                    "POST",
                    format!("{scope}/users/{account}/tokens"),
                    json!({"name":name,"scopes":t.scopes}),
                )
            }
            Tokens => (
                "GET",
                format!(
                    "{}/users/{account}/tokens{query}",
                    if self.scope == Admin { &scope } else { root }
                ),
                Value::Null,
            ),
            Register => (
                "POST",
                format!("{scope}/actions/runners"),
                json!({"name":name}),
            ),
            Declare => (
                "POST",
                format!("{}/api/actions/runner.v1.RunnerService/Declare", t.base_url),
                json!({"version":"wormation","labels":[]}),
            ),
            RegistrationToken => (
                "GET",
                format!("{scope}/actions/runners/registration-token"),
                Value::Null,
            ),
            LegacyToken => (
                "GET",
                format!("{scope}/runners/registration-token"),
                Value::Null,
            ),
            Enroll => (
                "POST",
                format!(
                    "{}/api/actions/runner.v1.RunnerService/Register",
                    t.base_url
                ),
                json!({"name":name,"version":"wormation","labels":[]}),
            ),
            Hooks => ("GET", format!("{scope}/hooks{query}"), Value::Null),
            Hook => ("GET", format!("{scope}/hooks/{name}"), Value::Null),
            CreateHook | EditHook => {
                let mut body =
                    json!({"active":false,"config":{"url":t.endpoint,"content_type":"json"}});
                if self.op == CreateHook {
                    body["type"] = json!("forgejo");
                    ("POST", format!("{scope}/hooks"), body)
                } else {
                    ("PATCH", format!("{scope}/hooks/{name}"), body)
                }
            }
            GitHooks => ("GET", format!("{scope}/hooks/git"), Value::Null),
            GitHook => ("GET", format!("{scope}/hooks/git/{name}"), Value::Null),
            EditGitHook => ("PATCH", format!("{scope}/hooks/git/{name}"), json!({})),
            CreateAccount => (
                "POST",
                format!("{scope}/users"),
                json!({"username":account,"email":t.email,"must_change_password":true}),
            ),
            EditAccount => (
                "PATCH",
                format!("{scope}/users/{account}"),
                json!({"must_change_password":true}),
            ),
            Mirrors => ("GET", format!("{scope}/push_mirrors{query}"), Value::Null),
            Mirror => ("GET", format!("{scope}/push_mirrors/{name}"), Value::Null),
            AddMirror => (
                "POST",
                format!("{scope}/push_mirrors"),
                json!({"remote_address":t.endpoint,"remote_username":account,"interval":"8h0m0s","sync_on_commit":false}),
            ),
            Migrate => (
                "POST",
                format!("{root}/repos/migrate"),
                json!({"service":"git","clone_addr":t.endpoint,"auth_username":account,"repo_owner":t.owner,"repo_name":t.repo,"private":true}),
            ),
        };
        Ok(Request {
            method,
            url,
            public,
            host,
        })
    }

    pub fn input_field(self, body: &mut Value) -> &mut Value {
        match self.op {
            CreateHook | EditHook => &mut body["config"]["secret"],
            EditGitHook => &mut body["content"],
            VerifyKey => &mut body["armored_signature"],
            CreateAccount | EditAccount => &mut body["password"],
            AddMirror => &mut body["remote_password"],
            Migrate => &mut body["auth_password"],
            Secret => &mut body["data"],
            _ => unreachable!("no input"),
        }
    }
}

fn git_name(name: &str) -> bool {
    matches!(name, "pre-receive" | "update" | "post-receive")
}

// Deserialize only typed public metadata. Never forward a remote object,
// free-form strings, configuration, URLs, scripts, errors or headers.
#[derive(Deserialize)]
struct Record {
    id: Option<i64>,
    active: Option<bool>,
    is_active: Option<bool>,
    name: Option<String>,
    remote_name: Option<String>,
    sync_on_commit: Option<bool>,
    login: Option<String>,
    full_name: Option<String>,
    private: Option<bool>,
}

impl Profile {
    pub fn rows(self, t: &Target, status: u16, body: &[u8]) -> Result<Vec<Value>> {
        ensure!(status == 200, DENIED);
        if let Federation(route) = self.op {
            return route.rows(t, body);
        }
        let many = matches!(self.op, Tokens | Hooks | GitHooks | Mirrors);
        let records: Vec<Record> = if many {
            serde_json::from_slice(body)?
        } else {
            vec![serde_json::from_slice(body)?]
        };
        ensure!(
            records.len() <= 1024 && (t.limit == 0 || records.len() <= t.limit as usize),
            DENIED
        );
        records.into_iter().map(|r| self.record(t, r)).collect()
    }

    fn record(self, t: &Target, r: Record) -> Result<Value> {
        let id = || r.id.filter(|id| *id > 0).context(DENIED);
        Ok(match self.op {
            Job => json!({"id":id()?}),
            Tokens => json!({"id":id()?}),
            Hook | Hooks | CreateHook | EditHook => {
                let id = id()?;
                ensure!(
                    !matches!(self.op, Hook | EditHook) || id.to_string() == t.name,
                    DENIED
                );
                let active = r.active.context(DENIED)?;
                ensure!(self.read() || !active, DENIED);
                json!({"id":id,"active":active})
            }
            GitHook | GitHooks | EditGitHook => {
                let name = r.name.context(DENIED)?;
                ensure!(
                    git_name(&name) && (self.op == GitHooks || name == t.name),
                    DENIED
                );
                json!({"name":name,"is_active":r.is_active.context(DENIED)?})
            }
            Mirror | Mirrors | AddMirror => {
                let name = r.remote_name.context(DENIED)?;
                ensure!(
                    name.starts_with("remote_mirror_")
                        && identifier(&name)
                        && (self.op != Mirror || name == t.name),
                    DENIED
                );
                json!({"remote_name":name,"sync_on_commit":r.sync_on_commit.context(DENIED)?})
            }
            CreateAccount | EditAccount => {
                ensure!(r.login.as_ref() == Some(&t.account), DENIED);
                json!({"id":id()?})
            }
            Migrate => {
                ensure!(
                    r.private == Some(true)
                        && r.full_name == Some(format!("{}/{}", t.owner, t.repo)),
                    DENIED
                );
                json!({"id":id()?})
            }
            _ => anyhow::bail!(DENIED),
        })
    }

    pub fn project(
        self,
        t: &Target,
        status: u16,
        body: &[u8],
    ) -> Result<(Value, Option<SecretFields>)> {
        match self.op {
            Federation(route) => route.receipt(status, body),
            Secret => super::project(Action::UpdateRepoSecret, status, body, t),
            Register => super::project(Action::RegisterRepoRunner, status, body, t),
            Issue => super::project(Action::UserCreateToken, status, body, t),
            Challenge => {
                ensure!(
                    status == 200 && body.len() == 64 && body.iter().all(u8::is_ascii_graphic),
                    UNCERTAIN
                );
                Ok((
                    json!({"captured":true}),
                    Some(SecretFields::from_strings(
                        [("challenge".into(), std::str::from_utf8(body)?.to_owned())].into(),
                    )),
                ))
            }
            VerifyKey => {
                #[derive(Deserialize)]
                struct Key {
                    id: i64,
                    key_id: String,
                    verified: bool,
                }
                ensure!(matches!(status, 200 | 201), UNCERTAIN);
                let key: Key = serde_json::from_slice(body)?;
                ensure!(
                    key.id > 0 && key.key_id == t.name && key.verified,
                    UNCERTAIN
                );
                Ok((json!({"id":key.id,"verified":true}), None))
            }
            CreateClient | UpdateClient => {
                #[derive(Deserialize)]
                struct Application {
                    id: i64,
                    name: String,
                    confidential_client: bool,
                    redirect_uris: Vec<String>,
                    client_id: String,
                    client_secret: String,
                }
                ensure!(
                    status == if self.op == CreateClient { 201 } else { 200 },
                    UNCERTAIN
                );
                let app: Application = serde_json::from_slice(body)?;
                ensure!(
                    app.id > 0
                        && (self.op == CreateClient || app.id.to_string() == t.account)
                        && app.name == t.name
                        && app.confidential_client
                        && app.redirect_uris == [t.endpoint.as_str()]
                        && identifier(&app.client_id)
                        && (1..=4096).contains(&app.client_secret.len())
                        && app.client_secret.bytes().all(|b| b.is_ascii_graphic()),
                    UNCERTAIN
                );
                Ok((
                    json!({"id":app.id,"captured":true}),
                    Some(SecretFields::from_strings(
                        [
                            ("clientId".into(), app.client_id),
                            ("clientSecret".into(), app.client_secret),
                        ]
                        .into(),
                    )),
                ))
            }
            CheckClient => {
                #[derive(Deserialize)]
                struct Introspection {
                    active: bool,
                }
                ensure!(
                    status == 200 && !serde_json::from_slice::<Introspection>(body)?.active,
                    UNCERTAIN
                );
                Ok((json!({"authenticated":true}), None))
            }
            RegistrationToken | LegacyToken => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Registration {
                    token: String,
                }
                ensure!(status == 200, UNCERTAIN);
                let token = serde_json::from_slice::<Registration>(body)?.token;
                ensure!(
                    (1..=4096).contains(&token.len())
                        && token.bytes().all(|b| b.is_ascii_graphic()),
                    UNCERTAIN
                );
                Ok((
                    json!({"captured":true}),
                    Some(SecretFields::from_strings([("token".into(), token)].into())),
                ))
            }
            Enroll => {
                #[derive(Deserialize)]
                struct Registered {
                    runner: Runner,
                }
                #[derive(Deserialize)]
                struct Runner {
                    id: String,
                    uuid: String,
                    token: String,
                }
                ensure!(status == 200, UNCERTAIN);
                let runner = serde_json::from_slice::<Registered>(body)?.runner;
                let id = runner.id.parse::<i64>()?;
                ensure!(
                    id > 0
                        && runner.uuid.parse::<Uuid>()?.to_string() == runner.uuid
                        && (1..=4096).contains(&runner.token.len())
                        && runner.token.bytes().all(|b| b.is_ascii_graphic()),
                    UNCERTAIN
                );
                Ok((
                    json!({"id":id,"captured":true}),
                    Some(SecretFields::from_strings(
                        [("uuid".into(), runner.uuid), ("token".into(), runner.token)].into(),
                    )),
                ))
            }
            _ => {
                ensure!(
                    status
                        == if matches!(self.op, CreateAccount | CreateHook | Migrate) {
                            201
                        } else {
                            200
                        },
                    UNCERTAIN
                );
                Ok((self.record(t, serde_json::from_slice(body)?)?, None))
            }
        }
    }
}
