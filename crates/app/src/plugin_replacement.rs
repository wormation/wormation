//! One reviewed node at a time. Never resolve a package by its display name.
use crate::{Error, Result, flows, internal_tables};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wormation_credentials::plugin::{Destinations, service_url};
use wormation_db::{PgPool, Uuid, flows as store, internal_tables::Authority, versions};
use wormation_nodes::Registry;

pub struct Release {
    pub native: &'static str,
    pub target: &'static str,
    pub recipe: &'static str,
    pub manifest: &'static str,
    pub base: &'static str,
    pub service_path: bool,
}

const WP_BEARER: &str = "plugin:69d0704c86752fea4492daa06aa48ba038b2fb2b0ec6fe52c98050efad00cc31";
pub const RELEASES: &[Release] = &[
    Release {
        native: "integration.discord",
        target: "tenantpkg.discord.discord.bot@0.1.0:2c8f5d8a0bff9d914457acd99edae73256c3cf1d37e0a71b7c03e42c2f61fdd8",
        recipe: "plugin:0edc35c68b4bcc359b65379bb3afb0fb6503cabf73e3128a26bdac1395fe3fa2",
        manifest: DISCORD_MANIFEST,
        base: "https://discord.com",
        service_path: false,
    },
    Release {
        native: "integration.discordWebhook",
        target: "tenantpkg.discord.discord.webhook@0.1.0:2c8f5d8a0bff9d914457acd99edae73256c3cf1d37e0a71b7c03e42c2f61fdd8",
        recipe: "plugin:3dc01ea0d98ecd959761ca5dbcfd9c72e6a7b41331b602712ba3ef9b94cac2b9",
        manifest: DISCORD_MANIFEST,
        base: "https://discord.com",
        service_path: false,
    },
    Release {
        native: "integration.discordApproval",
        target: "tenantpkg.discord.discord.approval@0.1.0:2c8f5d8a0bff9d914457acd99edae73256c3cf1d37e0a71b7c03e42c2f61fdd8",
        recipe: "plugin:7d3ad0686f5f0e6a32905918ae44d6d0b5238225054418cb6e0e78562a047697",
        manifest: DISCORD_MANIFEST,
        base: "https://discord.com",
        service_path: false,
    },
    Release {
        native: "integration.forgejo",
        target: "tenantpkg.forgejo.forgejo.repository@0.1.0:b7380174f35374221638c2ae81cbfabebc33dd2b51317debd55cca34ff5bd30e",
        recipe: "http",
        manifest: "82446cc101a1587aa51cd7c37966deb4302d17dc83122c742149ff188d09bb26",
        base: "",
        service_path: true,
    },
    Release {
        native: "integration.gitlab",
        target: "tenantpkg.gitlab.gitlab.project@0.1.0:6db7c4841ea061021ba808aacdead621ce998eb421ff69203136fbcc06b82ffa",
        recipe: "http",
        manifest: "ea1515d05a044a77fb43320c7ea0494a2c85e4945290c93e18dd1a144d205123",
        base: "https://gitlab.com",
        service_path: true,
    },
    Release {
        native: "integration.github",
        target: "tenantpkg.github.github.repository@0.1.0:14ed3d79f54e2196bd03eb3caff548bf21dc5d4b3551d249c4ff4debf97cad03",
        recipe: "http",
        manifest: "25af6dcecd41d9af05824b8461423da9f656acd730c6cecf446013c50a8a6fdc",
        base: "https://api.github.com",
        service_path: true,
    },
    Release {
        native: "integration.gmail",
        target: "tenantpkg.gmail.gmail.messages@0.1.0:58c0038d9c889cb03e856f5cf4334394a30a8d2ce068399adad8667d97c34bed",
        recipe: "plugin:fd6f6ea20b50a2744bac5d54f031e8ed9ca17e5dec7d3490a5b4a1c0e87cdf24",
        manifest: "1b669c6c044494c259b3da54e8f914890500539bb8c6f6f4cbc0d9ff99fb4472",
        base: "https://gmail.googleapis.com",
        service_path: false,
    },
    Release {
        native: "integration.sheets",
        target: "tenantpkg.google-sheets.sheets.values@0.1.0:bd82874445b8cf51d21da098c1aac3f19d05f106649c74118a014481927e96bf",
        recipe: "plugin:ead26eb5b0070a27b4133fbd74e453d3712455b5532a9927137da5a506531c03",
        manifest: "3bdf95e6de8554ae000cf245d7ba1e1041cb049096a22d7fa20a7df16e991acf",
        base: "https://sheets.googleapis.com",
        service_path: false,
    },
    Release {
        native: "integration.telegram",
        target: "tenantpkg.telegram.telegram.messages@0.1.0:839025f1f69d63ebfe634d1d6bca744b6c6a8a63d66fa056588f2a2b28b91eaf",
        recipe: "plugin:e1e18df73628299a17fe5b0ea1ffa10c7ef99238e0c2daf4e7dcabdcf6e771b8",
        manifest: "6c2b98521475e592fbac95392e6867f53d610b275d5634862f80ab64707d56c0",
        base: "https://api.telegram.org",
        service_path: false,
    },
    Release {
        native: "integration.googleDrive",
        target: "tenantpkg.google-drive.drive.upload@0.1.0:17c689412dfdb6957ac136a5beed4358e826dda4df9bb8e9a4db0287e606b3cd",
        recipe: "plugin:3d17b88ea1016f7020fcadd2408498acd24c8ab06071ce2250c726c3c19e6a1c",
        manifest: "991975bf1fffe0cf62cf403d2e8516c71436684c18266432949c9e2a1788f681",
        base: "https://www.googleapis.com",
        service_path: false,
    },
    Release {
        native: "integration.googleCalendar",
        target: "tenantpkg.google-calendar.calendar.events@0.1.0:1caacd501b77da27c9d8745a96310522230dca83e9a78837200dc8d9a43746dd",
        recipe: "plugin:0b15607863700596b27613cbf089834757a88b596c70d8d9db9b1021e6646c2e",
        manifest: "a724ddac7d5aaa0481e9c3358f69a2921c59e85414f669ac50278ae2c894311a",
        base: "https://www.googleapis.com",
        service_path: false,
    },
    Release {
        native: "integration.notion",
        target: "tenantpkg.notion.notion.pages@0.1.0:b0f25d42fe0acc8fbe9d7db1a416452902c91df98974f935b7ec9d20e99e7c54",
        recipe: "http",
        manifest: "54912416f7d7b2a535ae967179e79da47d438afba95a54e5764fbd25abdaf14b",
        base: "https://api.notion.com",
        service_path: false,
    },
    Release {
        native: "integration.slack",
        target: "tenantpkg.slack.slack.messages@0.1.0:b600371825421a3ce7c0676eb479a09fa0db05fafbba600269b54f2ac810f6ee",
        recipe: "http",
        manifest: "2cd6882f8a76bd92aa69e4f811a44516c2f819825e00577ef2e0046fba997d64",
        base: "https://slack.com",
        service_path: false,
    },
    Release {
        native: "integration.youtube",
        target: "tenantpkg.youtube.youtube.liked@0.1.0:09e5b33ab8d4c56b00136b8b70b359f3c3d97ec07a522af78cf19cf6a6cf3665",
        recipe: "plugin:319900cd344178e7fa52819ec0c142f73884e045e3ace82f96b71f867f4956fa",
        manifest: "dbd9ca7b9bad6f14807b85a26760519d6544583c7b6bbe63d5b1471e547aa2d1",
        base: "https://youtube.googleapis.com",
        service_path: false,
    },
    Release {
        native: "integration.airtable",
        target: "tenantpkg.airtable.airtable.records@0.1.0:b29b539760be0b5821845db31e1f8b671d8ff9f4759140112b9583ec48ddb9b9",
        recipe: "http",
        manifest: "0b8690347982d395e6ddd5b4bef9a86551ac9bca807a52f298cca01632424500",
        base: "https://api.airtable.com",
        service_path: false,
    },
    Release {
        native: "integration.wordpress",
        target: "tenantpkg.wordpress.wordpress.content@0.1.0:7305816c93866f83519edc92fe571ad36cf77e593adf24c9c14f574335679912",
        recipe: "plugin:91aa5272d91a5946f61ca18ccc1783ba942b724eb1d9341e027e3f46fb4dffbd",
        manifest: "abf17b0202d35a18248ba8f9f4b62c46acd60962d13c162b4df2a3230bc99cfa",
        base: "",
        service_path: true,
    },
    Release {
        native: "integration.capacities",
        target: "tenantpkg.capacities.capacities.write@0.1.0:30fe77fde82c0cb92cb6aff7f0fb41b936a7d1bcd8b94cc74656b58d43dcf659",
        recipe: "plugin:65cfebca365a0cd356c13576e19d0e3fa030f9921437e8520d023c66d1ef7c1d",
        manifest: "dbb314382f10af1275aa4b2b613d79eda21cc5cfb05c27f97f6e24dac43a0179",
        base: "https://api.capacities.io",
        service_path: false,
    },
    Release {
        native: "integration.postiz",
        target: "tenantpkg.postiz.postiz.schedule@0.1.0:c085c290d964c7ce548770e161eb8cd5ae0b39c47b9d4ca4a063401c6c2818a7",
        recipe: "plugin:42b5fe161a4732c22abaec5a208a8910ce7c7fc2169480a8bf98d800abb6a8f5",
        manifest: "f5f62e7baec70ae2127f42f21ed105c543d1afb6704c5c6000257ff6991c37e8",
        base: "https://api.postiz.com/public/v1",
        service_path: true,
    },
    Release {
        native: "integration.nocoDb",
        target: "tenantpkg.nocodb.nocodb.records@0.1.0:b380ee9e8f69f3928bef0a435c32e09e91983f4907ac5d3c2d7f16c785533a9e",
        recipe: "plugin:e2f1d80ca9d6c6e4121618a94375eaae15a48471c9ed9b15c80d85dbd7ea9367",
        manifest: "35badef95c9a94776d8b3208691fb3a219c518d198f7ae2959802652e7bc33fe",
        base: "https://app.nocodb.com",
        service_path: true,
    },
    Release {
        native: "integration.todoist",
        target: "tenantpkg.todoist.todoist.tasks@0.1.0:37f633bcfe3fe7e05aaf798855417549d02a2756a3beebe8f5565a7deddf4bc3",
        recipe: "plugin:345a2875185d81edd87031e50a520df67747f30e88f06dddc947daa12a8608ec",
        manifest: "b232490e83ec5010e61695ca791251ce4bc38f2a24581a45c693db354337cbd8",
        base: "https://api.todoist.com/api/v1",
        service_path: false,
    },
    Release {
        native: "integration.homeAssistant",
        target: "tenantpkg.home-assistant.homeassistant.state@0.1.0:567516fb03ff411e430b606565eab6ce8d93a2734b46cf184e413ceb984d11ed",
        recipe: "plugin:1dd678c273280b3d6508a034ffbdb0e74f7d914eeb4b4d4a3a27b06c52ea52f5",
        manifest: "9cb98d34bab6d55d16fdb145b6b159f3f5f7777704bceb65832913c60897ad88",
        base: "",
        service_path: true,
    },
];

pub fn replacement(kind: &str) -> Option<&'static Release> {
    RELEASES.iter().find(|r| r.native == kind)
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Selection {
    pub flow_id: String,
    pub node_id: String,
    pub draft_version: i64,
    /// Explicit new binding. Never copy secrets from the old credential.
    pub credential_id: String,
    /// Omit for preview. Supply the returned review hash to save the draft.
    pub review: Option<String>,
}

#[derive(Serialize)]
pub struct Preview {
    pub source: String,
    pub behavior_version: u32,
    pub target: &'static str,
    pub required_type: &'static str,
    pub previous_credential: String,
    pub credential: String,
    pub blockers: Vec<String>,
    pub notes: Vec<String>,
    pub review: String,
    pub draft_version: i64,
}

const DISCORD_MANIFEST: &str = "0042c3bcf576166f5210c83917883bd595366c20e9f1d1d7863a5de99c35c7be";

pub async fn review(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    mut authority: Authority,
    input: Selection,
) -> Result<Preview> {
    let id =
        Uuid::parse_str(&input.flow_id).map_err(|_| Error::Invalid("invalid flow ID".into()))?;
    let mut flow = flows::get(pool, tenant, id).await?;
    if flow.draft_version != input.draft_version || flow.archived_at.is_some() {
        return Err(Error::Conflict("reload the current draft before reviewing"));
    }
    let node = flow
        .definition
        .0
        .nodes
        .iter_mut()
        .find(|n| n.id == input.node_id)
        .ok_or(Error::NotFound("node"))?;
    let release = replacement(&node.kind).ok_or(Error::NotFound("verified replacement"))?;
    let mut preview = Preview {
        source: node.kind.clone(),
        behavior_version: node.behavior_version.unwrap_or(1),
        target: release.target,
        required_type: release.recipe,
        previous_credential: node.config["credential"]
            .as_str()
            .unwrap_or_default()
            .into(),
        credential: input.credential_id.clone(),
        blockers: vec![],
        notes: vec![],
        review: String::new(),
        draft_version: flow.draft_version,
    };
    let discord_bot = release.native == "integration.discord";
    if !crate::native_retirement::candidate(registry, release.native, preview.behavior_version)
        || !node.config.is_object()
    {
        return Err(Error::Invalid(
            "unsupported native behavior version or configuration".into(),
        ));
    }
    let wordpress = release.native == "integration.wordpress";
    let forge = match release.native {
        "integration.gitlab" => Some("gitlabApi"),
        "integration.github" => Some("githubApi"),
        "integration.forgejo" => Some("forgejoApi"),
        _ => None,
    };
    let alternative = matches!(release.native, "integration.sheets" | "integration.gmail");
    let keep_http = alternative
        && !preview.credential.is_empty()
        && preview.credential == preview.previous_credential;
    let reuse_http = release.recipe == "http" || keep_http;
    let google = (alternative && !keep_http)
        || matches!(
            release.native,
            "integration.youtube" | "integration.googleCalendar" | "integration.googleDrive"
        );
    if google
        && let Some(native) = registry.get(release.native)
        && let Err(error) = native.check_config(&node.config)
    {
        preview.blockers.push(error);
    }
    let signed_wait = discord_bot
        && preview.behavior_version == 2
        && node.config["resource"].as_str().unwrap_or("message") == "message"
        && node.config["operation"] == "wait";
    if release.manifest == DISCORD_MANIFEST {
        let native = registry
            .lookup(release.native, node.behavior_version)
            .ok_or(Error::NotFound("native Discord behavior"))?;
        if let Err(message) = native.check_config(&node.config) {
            preview.blockers.push(message);
        }
        if discord_bot && preview.behavior_version == 1 {
            node.config["legacySend"] = true.into();
            preview.notes.push("Enable legacy send to retain the channel, query pairs, JSON body and response envelope. Confirm the same bot.".into());
        } else if discord_bot && node.config.get("legacySend").is_some() {
            preview
                .blockers
                .push("Remove the conflicting legacySend field before replacing a v2 node.".into());
        }
    }
    let operation = node.config["operation"].as_str();
    match release.native {
        "integration.discord" if signed_wait => preview.notes.push("Keep the responder, channel and timeout. Approve signed-response. Existing waits resume on the original implementation.".into()),
        "integration.discord" => preview.notes.push("Confirm the bot and permissions. Keep batches above 16 inputs or HTTP bodies above 2 MiB native.".into()),
        "integration.discordWebhook" => preview.notes.push("Select a webhook credential for the same channel. Mentions remain disabled. No bot access is needed.".into()),
        "integration.discordApproval" => preview.notes.push("Confirm the approval bot and downstream Approval node. Existing decisions and pending runs stay on their saved revisions.".into()),
        "integration.sheets" => {
            if operation == Some("append") {
                preview.required_type = "plugin:eb4c10bc12a3b731cc2c41691c3be92b7dbc5341cb2a5f98adbcb3c38a8cf550";
            }
            preview.notes.push("Confirm the spreadsheet, range, query pairs and body expressions. Append defaults to RAW unless valueInputOption is supplied. Preview does not append rows.".into());
            for key in ["spreadsheet", "range"] {
                if node.config[key].as_str().is_none_or(|s| s.trim().is_empty()) {
                    preview.blockers.push(format!("Enter the {key} before switching."));
                }
            }
        }
        "integration.gmail" => {
            if operation == Some("send") {
                preview.required_type = "plugin:d87350f8247d0269a04f271478d0d88cca54dcda10a6ec7c962bd8849dca89e2";
            }
            preview.notes.push("Confirm the mailbox, query pairs, message ID and raw message body. Preview does not send mail.".into());
            if operation == Some("message") && node.config["message"].as_str().is_none_or(|s| s.trim().is_empty()) {
                preview.blockers.push("Enter the message ID before switching.".into());
            }
        }
        "integration.youtube" => {
            let size = node.config["pageSize"].as_u64().unwrap_or(50);
            let pages = node.config["maxPages"].as_u64().unwrap_or(1);
            preview.notes.push(format!(
                "Keep page size {size}, maximum pages {pages} and the starting token. Confirm the linked read-only Google account and YouTube channel."
            ));
        }
        "integration.googleCalendar" => {
            let calendar = node.config["calendarId"].as_str().unwrap_or_default();
            if node.config.get("operation").is_none() || operation == Some("list") {
                let pages = node.config["maxPages"].as_u64().unwrap_or(5);
                preview.notes.push(format!(
                    "Keep calendar {calendar}, window, starting token and maximum pages {pages}. Confirm the linked read-only Calendar account."
                ));
            } else if matches!(operation, Some("create" | "update")) {
                preview.required_type = "plugin:02f8106ee42ed70a624d5cc1a6d59244adbf6d56734e43dca25faa4b436711ea";
                preview.notes.push(format!(
                    "Keep calendar {calendar}, event ID and event expressions. Confirm the linked Calendar edit account. Preview does not write an event."
                ));
            } else {
                preview.blockers.push("Select a supported Calendar operation.".into());
            }
        }
        "integration.googleDrive" => preview.notes.push(
            "Keep the binary reference, filename and folder expressions. Confirm the linked Drive account and binary-upload grant. Only authorized input files up to 5,000,000 bytes each can be uploaded. Keep batches over 16 items or uploads exceeding the plugin deadline native.".into(),
        ),
        "integration.telegram" => {
            if node.config["query"].as_array().is_some_and(|pairs| !pairs.is_empty()) {
                preview.blockers.push("Keep Telegram requests with query parameters native. The plugin accepts message fields in the JSON body only.".into());
            }
            preview.notes.push(
                "Keep the chat ID and message JSON expressions. Confirm the same bot using a new plugin credential. Preview sends nothing.".into(),
            );
        }
        "integration.notion" => {
            if operation == Some("page") && node.config["page"].as_str().is_none_or(str::is_empty) {
                preview.blockers.push("Enter the Notion page ID.".into());
            }
            preview.notes.push("Keep the page ID, query, JSON expressions and Notion-Version 2022-06-28. Confirm the same workspace credential.".into());
        }
        "integration.slack" => preview.notes.push(
            "Keep the workspace credential, channel query and message JSON expressions. Preview sends nothing. Check body.ok after execution.".into(),
        ),
        _ => (),
    }
    let base = match node
        .config
        .get(if wordpress { "siteOrigin" } else { "baseUrl" })
    {
        None => release.base,
        Some(value) => value.as_str().unwrap_or_default().trim_end_matches('/'),
    };
    if !release.service_path && base != release.base {
        preview.blockers.push(format!(
            "Keep this endpoint native. Supported base: {}",
            release.base
        ));
    }
    let base = base.to_owned();
    if let Some(api) = forge {
        if wormation_credentials::forge::root(&base).as_deref() != Some(base.as_str()) {
            preview
                .blockers
                .push("Confirm the exact HTTPS forge base URL.".into());
        } else {
            let fields: &[&str] = if api == "gitlabApi" {
                &["project"]
            } else {
                &["owner", "repository"]
            };
            if fields
                .iter()
                .any(|key| node.config[*key].as_str().is_none_or(str::is_empty))
            {
                preview
                    .blockers
                    .push("Complete the project or repository fields.".into());
            }
            preview.notes.push(format!(
                "Keep {} at {base}, query pairs, JSON expressions and the existing credential. No trigger or Marketplace settings change.",
                fields.join(" and ")
            ));
        }
    }
    let public = wordpress && preview.previous_credential.is_empty();
    if public {
        preview.required_type = "";
        let operation = node
            .config
            .get("operation")
            .map_or(Some("find"), |v| v.as_str());
        if !input.credential_id.is_empty()
            || !matches!(
                operation,
                Some(
                    "get"
                        | "find"
                        | "getPage"
                        | "findPages"
                        | "getUser"
                        | "findUsers"
                        | "findCategories"
                        | "findTags"
                )
            )
        {
            preview
                .blockers
                .push("Public reads must remain anonymous.".into());
        }
    }
    let credential = Uuid::parse_str(&input.credential_id).ok();
    node.kind = release.target.into();
    node.behavior_version = None;
    if !public {
        node.config["credential"] = input.credential_id.into();
    }
    internal_tables::require_author(&flow.definition, authority.access)?;
    authority.access = Default::default();
    if flow
        .definition
        .nodes
        .iter()
        .any(|n| n.kind == "core.mapFields" && n.behavior_version == Some(2))
    {
        flows::require_capabilities(pool, &flow.definition).await?;
    }
    let mut tx = pool.begin().await?;
    // Preserve the saved authentication strategy, even on the first preview
    // before a replacement credential has been selected.
    let mut previous = None;
    if (wordpress && !public) || reuse_http {
        previous = sqlx::query_as::<_, (String, chrono::DateTime<chrono::Utc>)>(
            "SELECT type, updated_at FROM credentials WHERE tenant_id=$1 AND id=$2
             AND CASE WHEN type=$4 THEN public_meta->>'baseUrl'=$3
                      ELSE public_meta->>'origin'=$5 END FOR SHARE",
        )
        .bind(tenant)
        .bind(Uuid::parse_str(&preview.previous_credential).ok())
        .bind(&base)
        .bind(forge)
        .bind(if forge.is_some() {
            url::Url::parse(&base)
                .ok()
                .map(|url| url.origin().ascii_serialization())
        } else {
            Some(base.clone())
        })
        .fetch_optional(&mut *tx)
        .await?;
        let source_type = previous.as_ref().map(|(kind, _)| kind.as_str());
        if reuse_http {
            if let Some(kind) = wormation_nodes::HTTP_CREDENTIALS
                .iter()
                .copied()
                .chain(forge)
                .find(|kind| Some(*kind) == source_type)
            {
                preview.required_type = kind;
            } else {
                preview
                    .blockers
                    .push("Check the original HTTP credential and its exact origin.".into());
            }
            if preview.credential.is_empty() || preview.credential != preview.previous_credential {
                preview
                    .blockers
                    .push("Confirm the existing HTTP credential to preserve the binding.".into());
            }
        } else {
            match source_type {
                Some("httpBasic") => (),
                Some("httpBearer") => preview.required_type = WP_BEARER,
                _ => preview
                    .blockers
                    .push("Check the original credential type and site origin.".into()),
            }
        }
    }
    // Lock activation and the explicitly selected credential through the revision-guarded save.
    let installation: Option<(Uuid, Vec<String>)> = sqlx::query_as(
        "SELECT installation, approved_hosts FROM plugin_versions WHERE tenant_id=$1 AND enabled
         AND $2=ANY(kinds) AND manifest_hash=decode($3,'hex') AND digest=sha256(component)
         AND digest=decode(split_part($2::text, ':', 2),'hex')
          AND (NOT (operation_requests ? $2) OR
               coalesce(operation_grants -> $2::text, '[]'::jsonb) @>
               CASE WHEN $6 THEN (operation_requests -> $2::text) - 'http-alternative'::text
                    WHEN $9 THEN (operation_requests -> $2::text) - 'signed-response'::text
                    ELSE operation_requests -> $2::text END)
          AND CASE WHEN $8 THEN $7=ANY(approved_hosts)
                   WHEN $6 THEN
            ARRAY['accounts.google.com','oauth2.googleapis.com',$7]::text[] <@ approved_hosts
            ELSE tenant_hosts OR requested_hosts <@ approved_hosts END
          AND CASE WHEN $8 THEN (operation_grants -> $2::text) ? 'http-alternative'
                   WHEN $5 THEN requests_credential AND allow_credential
                  ELSE ($4='' OR $4=ANY(approved_types)) END FOR SHARE",
    )
    .bind(tenant)
    .bind(release.target)
    .bind(release.manifest)
    .bind(preview.required_type)
    .bind(reuse_http)
    .bind(google)
    .bind(release.base.trim_start_matches("https://"))
    .bind(keep_http)
    .bind(discord_bot && !signed_wait)
    .fetch_optional(&mut *tx)
    .await?;
    if installation.is_none() || registry.get(release.target).is_none() {
        preview.blockers.push(
            "Install the exact official release and approve its hosts, credential and required operations.".into(),
        );
    }
    // Lock both approvals and the exact account link. A provider account's
    // type is distinct from the version-specific consumer recipe.
    let binding: Option<(chrono::DateTime<chrono::Utc>, String)> = if google {
        sqlx::query_as(
            "SELECT c.updated_at, concat(c.oauth_authorized_at, ':', l.granted_at)
             FROM credentials c
             JOIN plugin_credential_links l ON l.tenant_id=c.tenant_id AND l.credential_id=c.id
             JOIN plugin_versions p ON p.tenant_id=c.tenant_id AND p.installation=c.provider_installation
             WHERE c.tenant_id=$1 AND c.id=$2 AND l.recipe=$3 AND l.installation=$4
               AND l.revoked_at IS NULL AND c.oauth_authorized_at IS NOT NULL
               AND c.sealed_fields ? 'grantedScope' AND c.sealed_fields ? 'accessToken'
               AND ARRAY['accounts.google.com','oauth2.googleapis.com',$5]::text[] <@ p.approved_hosts
               AND EXISTS (SELECT FROM approved_provider_accounts a WHERE a.tenant_id=c.tenant_id AND a.id=c.id)
               AND EXISTS (SELECT FROM active_plugin_credentials a WHERE a.tenant_id=c.tenant_id
                           AND a.id=c.id AND a.installation=l.installation AND a.recipe=l.recipe)
             FOR SHARE OF c,l,p",
        )
        .bind(tenant)
        .bind(credential)
        .bind(preview.required_type)
        .bind(installation.as_ref().map(|(id,_)| *id))
        .bind(release.base.trim_start_matches("https://"))
        .fetch_optional(&mut *tx)
        .await?
    } else if public || reuse_http {
        None
    } else {
        sqlx::query_as(
        "SELECT updated_at, coalesce(public_meta->>'origin','') || coalesce(public_meta->>'service_path','')
         FROM credentials c WHERE tenant_id=$1 AND id=$2 AND type=$3
         AND EXISTS (SELECT FROM active_plugin_credentials a
                     WHERE a.tenant_id=c.tenant_id AND a.id=c.id AND a.recipe=$3) FOR SHARE",
    )
    .bind(tenant)
    .bind(credential)
    .bind(preview.required_type)
    .fetch_optional(&mut *tx)
    .await?
    };
    if !public && !reuse_http && binding.is_none() {
        preview.blockers.push(if google {
            "Authorize a Google account and link it to this plugin version.".into()
        } else {
            "Select a credential created for this release.".into()
        });
    }
    if forge.is_some()
        && let Some((_, hosts)) = &installation
        && service_url(&base, Destinations::hosts(hosts), true).is_none()
    {
        preview
            .blockers
            .push("Approve the exact forge authority and check the API base path.".into());
    }
    if wordpress
        && let Some((_, hosts)) = &installation
        && service_url(&base, Destinations::hosts(hosts), false)
            .is_none_or(|(origin, _)| origin != base)
    {
        preview
            .blockers
            .push("Use the approved HTTPS site origin without a path.".into());
    }
    if release.service_path
        && let (Some((_, hosts)), Some((_, endpoint))) = (&installation, &binding)
        && (base != *endpoint || service_url(&base, Destinations::hosts(hosts), true).is_none())
    {
        preview.blockers.push(
            "Select a credential matching the approved HTTPS authority and base path.".into(),
        );
    }
    if !preview.blockers.is_empty() {
        return if input.review.is_some() {
            Err(Error::Conflict("replacement blocked; preview again"))
        } else {
            Ok(preview)
        };
    }
    let prepared = flows::prepare(registry, &flow.name, &flow.definition, None)?;
    let bytes = serde_json::to_vec(&(
        tenant,
        id,
        input.node_id,
        installation,
        previous,
        binding,
        flow.updated_at,
        &flow.definition,
        &preview,
    ))
    .map_err(|_| Error::Invalid("invalid review".into()))?;
    preview.review = hex::encode(Sha256::digest(bytes));
    if let Some(review) = input.review {
        if review != preview.review {
            return Err(Error::Conflict("replacement changed; preview again"));
        }
        let saved = store::save_in(
            &mut tx,
            tenant,
            store::Save {
                id: Some(id),
                name: &flow.name,
                definition: &flow.definition,
                enabled: flow.enabled,
                settings: None,
                credentials: &prepared.credentials,
                registrations: &prepared.registrations,
            },
            &versions::Edit {
                actor: authority.actor,
                table_authority: authority,
                message: "Replace native node with reviewed plugin",
                expected_version: Some(input.draft_version),
                expected_updated_at: Some(flow.updated_at),
                ..Default::default()
            },
            None,
        )
        .await?
        .ok_or(Error::Conflict("draft changed; preview again"))?;
        preview.draft_version = saved.draft_version;
        preview.review.clear();
        tx.commit().await?;
    }
    Ok(preview)
}
