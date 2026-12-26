//! Every provider that Rewind can use, and what is known about each. Only facts from official pages, with the page
//! beside the fact; all of them were read on 2026-12-25. Where a company says nothing clear, this says so.
//!
//! Left out on purpose:
//! - GitHub Models: "fully retired" since 2026-07-30 (docs.github.com/en/github-models/quickstart).
//! - GitHub Copilot: no official statement that other programs may use it.
//! - Z.ai's coding plan: "strictly limited to use within officially supported tools" (docs.z.ai/devpack/quick-start),
//!   and Rewind is not on that list. Its ordinary key works.
//! - The free chat models of OpenCode Zen: they "require OpenCode" (opencode.ai/docs/zen).
//! - Sign-in with a Claude or Google account: see `Provider::note` of these two.

use rw_llm::Kind;

/// Something a company says, and where it says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fact {
    pub text: &'static str,
    pub page: &'static str,
}

const fn fact(text: &'static str, page: &'static str) -> Fact {
    Fact { text, page }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Sign in with the browser. See `Connect::start_login`.
    Login,
    /// The user's own key. See `Connect::add_key`.
    Key,
    /// A program on this machine. See `Connect::local`.
    Local,
    /// Any address that speaks a known format. See `Connect::ask`.
    OwnAddress,
}

/// How to get and recognise a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// The variable that the provider's docs use. The key is kept under this name too.
    pub var: &'static str,
    /// Where one is made.
    pub page: &'static str,
    /// How its keys begin, if they all do. Only used to notice a key for somebody else.
    pub start: &'static str,
}

/// Something that the address needs besides the key. Not a secret, but kept in the same place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Need {
    pub var: &'static str,
    pub name: &'static str,
    pub page: &'static str,
}

/// Which models cost nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreeModels {
    /// Those with a price of zero in the provider's own list.
    PricedZero,
    /// Those of these names, also with a number for the version. One that ends in "-" stands for a whole family.
    Named(&'static [&'static str]),
    /// All of them, up to a limit.
    All,
}

/// A lasting way to use something without paying. Trials that end are in `Provider::cost` instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Free {
    pub models: FreeModels,
    /// What it is, and that it is free.
    pub offer: Fact,
    pub limits: Fact,
    /// What the company may do with the content of free use.
    pub data: Fact,
}

#[derive(Clone, Copy, Debug)]
pub struct Provider {
    /// What goes before the name of a model, as in "mistral/devstral".
    pub id: &'static str,
    pub name: &'static str,
    /// In the order to offer them.
    pub ways: &'static [Way],
    pub kind: Kind,
    /// With `{}` where `need` goes. Empty for local ones and the user's own.
    pub base_url: &'static str,
    /// Where the address and the format are documented.
    pub docs: &'static str,
    /// Where the list of models is, if not at the base address.
    pub list_at: Option<&'static str>,
    pub key: Option<Key>,
    pub need: Option<Need>,
    /// Who pays for what, in one line.
    pub cost: Fact,
    pub free: Option<Free>,
    /// What the company does with prompts and replies. None if its pages do not say it clearly.
    pub data: Option<Fact>,
    /// What else to know before choosing this.
    pub note: Option<Fact>,
}

/// To show under any list of prices and free offers.
pub const PRICES_CHANGE: &str =
    "Prices, limits and free offers change. The provider's own page decides.";
/// For a provider without `Provider::data`.
pub const DATA_UNKNOWN: &str = "We found no clear statement on what it does with your content.";

const fn hosted(
    (id, name): (&'static str, &'static str),
    kind: Kind,
    base_url: &'static str,
    docs: &'static str,
    key: Key,
    cost: Fact,
) -> Provider {
    Provider {
        id,
        name,
        ways: &[Way::Key],
        kind,
        base_url,
        docs,
        list_at: None,
        key: Some(key),
        need: None,
        cost,
        free: None,
        data: None,
        note: None,
    }
}

const fn key(var: &'static str, page: &'static str, start: &'static str) -> Key {
    Key { var, page, start }
}

impl Provider {
    const fn data(mut self, text: &'static str, page: &'static str) -> Self {
        self.data = Some(fact(text, page));
        self
    }
    const fn note(mut self, text: &'static str, page: &'static str) -> Self {
        self.note = Some(fact(text, page));
        self
    }
    const fn free(mut self, models: FreeModels, offer: Fact, limits: Fact, data: Fact) -> Self {
        self.free = Some(Free {
            models,
            offer,
            limits,
            data,
        });
        self
    }

    pub fn has(&self, way: Way) -> bool {
        self.ways.contains(&way)
    }

    /// Whether the provider lets other programs than its own use this model. Its list may name more.
    pub fn allows(&self, model: &str) -> bool {
        // "Free-tier chat models require OpenCode; use paid models or Go from other clients." opencode.ai/docs/zen
        self.id != "zen" || !(model.ends_with("-free") || model == "big-pickle")
    }

    /// Whether this model costs nothing with an ordinary key. `zero` is whether the list gives a price of zero.
    pub fn is_free(&self, model: &str, zero: bool) -> bool {
        match self.free.map(|f| f.models) {
            None => false,
            Some(FreeModels::PricedZero) => zero,
            Some(FreeModels::All) => true,
            Some(FreeModels::Named(names)) => {
                let version = |rest: &str| rest.bytes().all(|b| b == b'-' || b.is_ascii_digit());
                names.iter().any(|n| {
                    let rest = model.strip_prefix(n);
                    rest.is_some_and(|rest| n.ends_with('-') || version(rest))
                })
            }
        }
    }
}

/// The id of "Sign in with ChatGPT". A key for the OpenAI API is "openai".
pub const CHATGPT: &str = "chatgpt";
pub const OPENROUTER: &str = "openrouter";
pub const OLLAMA: &str = "ollama";
pub const LOCAL: &str = "local";
pub const OWN: &str = "own";

const LOCAL_COST: Fact = fact(
    "Free: the model runs on this machine, and nothing leaves it.",
    "https://docs.ollama.com/faq#does-ollama-send-my-prompts-and-answers-back-to-ollama-com",
);

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: CHATGPT,
        name: "ChatGPT",
        ways: &[Way::Login],
        kind: Kind::Responses,
        base_url: "https://api.openai.com/v1",
        docs: "https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference",
        list_at: None,
        key: None,
        need: None,
        cost: fact(
            "Uses your ChatGPT plan or your credits there. On Plus, the five-hour limit is shared by all apps.",
            "https://developers.openai.com/siwc/token-sharing-open-source/profiles-and-sessions#tracking-usage",
        ),
        free: None,
        data: None,
        note: Some(fact(
            "Rewind gets no access to your ChatGPT conversations. Usage and limits are at https://chatgpt.com/settings/usage",
            "https://developers.openai.com/siwc/token-sharing-open-source",
        )),
    },
    hosted(
        ("anthropic", "Anthropic"),
        Kind::Anthropic,
        "https://api.anthropic.com",
        "https://platform.claude.com/docs/en/api/overview",
        key("ANTHROPIC_API_KEY", "https://platform.claude.com/keys/api-keys", "sk-ant-"),
        fact("You pay per token.", "https://platform.claude.com/docs/en/about-claude/pricing"),
    )
    .data(
        "Not kept by default, though some models need 30 days. Not used for training without your permission.",
        "https://platform.claude.com/docs/en/manage-claude/api-and-data-retention",
    )
    .note(
        "Anthropic does not let other programs offer a sign-in with a Claude account. To use a Claude plan, start your \
         own Claude Code as a guest.",
        "https://code.claude.com/docs/en/legal-and-compliance",
    ),
    hosted(
        ("openai", "OpenAI"),
        Kind::OpenAi,
        "https://api.openai.com/v1",
        "https://developers.openai.com/api/docs/quickstart",
        key("OPENAI_API_KEY", "https://platform.openai.com/api-keys", ""),
        fact("You pay per token.", "https://developers.openai.com/api/docs/pricing"),
    )
    .data(
        "Not used for training unless you agree to it. Kept for up to 30 days to look for abuse.",
        "https://developers.openai.com/api/docs/guides/your-data",
    ),
    Provider {
        ways: &[Way::Login, Way::Key],
        ..hosted(
            (OPENROUTER, "OpenRouter"),
            Kind::OpenAi,
            "https://openrouter.ai/api/v1",
            "https://openrouter.ai/docs/quickstart",
            key("OPENROUTER_API_KEY", "https://openrouter.ai/settings/keys", "sk-or-"),
            fact(
                "You pay per token from credits, at the price of the company that runs the model. Buying credits by card \
                 costs 5.5% on top.",
                "https://openrouter.ai/docs/faq#pricing-and-fees",
            ),
        )
        .data(
            "Depends on the company that runs the model. In your OpenRouter settings you can keep out those that train on \
             your content.",
            "https://openrouter.ai/docs/guides/privacy/provider-logging",
        )
        .free(
            FreeModels::PricedZero,
            fact(
                "Models with a price of zero need no credits.",
                "https://openrouter.ai/docs/guides/routing/model-variants/free",
            ),
            fact(
                "20 requests a minute and 50 a day, or 1,000 a day once you have bought 10 credits.",
                "https://openrouter.ai/docs/api/reference/limits",
            ),
            fact(
                "Depends on the company that runs the model, and there is a setting of its own for free models.",
                "https://openrouter.ai/docs/guides/privacy/provider-logging",
            ),
        )
    },
    hosted(
        ("gemini", "Google Gemini"),
        Kind::OpenAi,
        "https://generativelanguage.googleapis.com/v1beta/openai",
        "https://ai.google.dev/gemini-api/docs/openai",
        key("GEMINI_API_KEY", "https://aistudio.google.com/apikey", ""),
        fact(
            "Some models are free up to a limit. With billing switched on you pay per token.",
            "https://ai.google.dev/gemini-api/docs/pricing",
        ),
    )
    .data(
        "On the free tier Google uses your content to improve its products, and people may read it; not in the EEA, \
         Switzerland or the UK. On the paid tier it does not.",
        "https://ai.google.dev/gemini-api/terms#unpaid-services",
    )
    .free(
        // The rows with "Free of charge" that can chat. Not 4 Carbon, 4 Neon and 3.1 Pro.
        FreeModels::Named(&[
            "gemini-helium",
            "gemini-4-hydrogen",
            "gemini-3.8-flash",
            "gemini-3.6-flash",
            "gemini-3.5-flash-lite",
            "gemini-3.1-flash-lite",
            "gemini-3-flash-preview",
            "gemini-2.5-flash-lite",
            "gemma-4-",
        ]),
        fact(
            "Free of charge while your project is on the free tier. With billing switched on it is charged.",
            "https://ai.google.dev/gemini-api/docs/pricing",
        ),
        fact(
            "Limits per minute and per day, for each project and model. Yours are at https://aistudio.google.com/rate-limit",
            "https://ai.google.dev/gemini-api/docs/rate-limits",
        ),
        fact(
            "Google uses it to improve its products and people may read it, so send nothing confidential. Not in the EEA, \
             Switzerland or the UK.",
            "https://ai.google.dev/gemini-api/terms#unpaid-services",
        ),
    )
    .note(
        "Google does not let other programs use the sign-in of Gemini CLI or Antigravity. To use a Google account, start \
         your own Antigravity as a guest.",
        "https://antigravity.google/terms",
    ),
    hosted(
        ("groq", "Groq"),
        Kind::OpenAi,
        "https://api.groq.com/openai/v1",
        "https://console.groq.com/docs/openai",
        key("GROQ_API_KEY", "https://console.groq.com/keys", "gsk_"),
        fact(
            "A free tier with tight limits. On the Developer tier you pay per token.",
            "https://console.groq.com/docs/billing-faqs",
        ),
    )
    .data(
        "Not kept by default. May be logged for up to 30 days when there are errors or suspected abuse.",
        "https://console.groq.com/docs/your-data",
    )
    .free(
        FreeModels::All,
        fact(
            "Free while your account is on the Free tier.",
            "https://console.groq.com/docs/billing-faqs",
        ),
        fact(
            "Tight limits per minute and per day, often too tight for long tasks. Yours are at \
             https://console.groq.com/settings/limits",
            "https://console.groq.com/docs/rate-limits",
        ),
        fact(
            "Not kept by default. May be logged for up to 30 days when there are errors or suspected abuse.",
            "https://console.groq.com/docs/your-data",
        ),
    ),
    hosted(
        ("deepseek", "DeepSeek"),
        Kind::OpenAi,
        "https://api.deepseek.com",
        "https://api-docs.deepseek.com/",
        key("DEEPSEEK_API_KEY", "https://platform.deepseek.com/api_keys", ""),
        fact("You pay per token.", "https://api-docs.deepseek.com/quick_start/pricing"),
    )
    .data(
        "Its privacy policy allows use for training, and says that data is stored in China.",
        "https://cdn.deepseek.com/policies/en-US/deepseek-privacy-policy.html",
    ),
    Provider {
        list_at: Some("https://api.mistral.ai/v1"),
        ..hosted(
        ("mistral", "Mistral"),
        Kind::OpenAi,
        // The address that takes OpenAI's format; the one without "openai" has a format of its own.
        "https://api.mistral.ai/openai/v1",
        "https://docs.mistral.ai/inference/conversations/chat-completion",
        key("MISTRAL_API_KEY", "https://console.mistral.ai/api-keys", ""),
        fact(
            "You pay per token, or use what a Pro, Max or Team plan includes. The free mode has no API usage.",
            "https://docs.mistral.ai/admin/billing-usage/usage-limits",
        ),
    )
    .data(
        "May be used to improve its models unless you switch that off in the Admin panel, under Privacy.",
        "https://help.mistral.ai/en/articles/455207-can-i-opt-out-of-my-input-or-output-data-being-used-for-training",
    )
    },
    hosted(
        ("xai", "xAI"),
        // "Chat Completions is deprecated": docs.x.ai/developers/model-capabilities/legacy/chat-completions
        Kind::Responses,
        "https://api.grok.com/v1",
        "https://docs.x.ai/developers/quickstart",
        key("XAI_API_KEY", "https://console.x.ai/team/default/api-keys", ""),
        fact("You pay per token from credits.", "https://docs.x.ai/developers/pricing"),
    )
    .data(
        "Kept for 30 days to look for abuse. Not used for training without your permission.",
        "https://docs.x.ai/developers/faq/security",
    ),
    hosted(
        ("zai", "Z.ai"),
        Kind::OpenAi,
        "https://api.z.ai/api/paas/v4",
        "https://docs.z.ai/api-reference/introduction",
        key("ZAI_API_KEY", "https://z.ai/manage-apikey/apikey-list", ""),
        fact(
            "You pay per token. GLM-4.7-Flash and GLM-4.5-Flash are free.",
            "https://docs.z.ai/guides/overview/pricing",
        ),
    )
    .data(
        "Content sent through the API is not used for training.",
        "https://docs.z.ai/legal-agreement/privacy-policy",
    )
    .free(
        FreeModels::Named(&["glm-4.7-flash", "glm-4.5-flash"]),
        fact(
            "Listed as free of charge.",
            "https://docs.z.ai/guides/overview/pricing",
        ),
        fact(
            "They depend on your account, and the provider shows them there.",
            "https://docs.z.ai/api-reference/rate-limit",
        ),
        fact(
            "Content sent through the API is not used for training.",
            "https://docs.z.ai/legal-agreement/privacy-policy",
        ),
    )
    .note(
        "Take a Standard API Key. The GLM Coding Plan may only be used in the programs that Z.ai lists, and Rewind is not \
         one of them.",
        "https://docs.z.ai/devpack/tool/others",
    ),
    hosted(
        ("moonshot", "Moonshot (Kimi)"),
        Kind::OpenAi,
        "https://api.moonshot.ai/v1",
        "https://platform.kimi.ai/docs/api/overview",
        key("MOONSHOT_API_KEY", "https://platform.kimi.ai/console/api-keys", ""),
        fact(
            "You pay per token, after paying in at least 1 dollar.",
            "https://platform.kimi.ai/docs/pricing/limits",
        ),
    )
    .data(
        "May be used for training. You can ask Moonshot to leave you out.",
        "https://platform.kimi.ai/docs/agreement/userprivacy",
    ),
    hosted(
        ("minimax", "MiniMax"),
        Kind::OpenAi,
        "https://api.minimax.io/v1",
        "https://platform.minimax.io/docs/api-reference/text-openai-api",
        key(
            "MINIMAX_API_KEY",
            "https://platform.minimax.io/user-center/basic-information/interface-key",
            "",
        ),
        fact(
            "You pay per token, or use an M Plan: its key works here too, as MiniMax allows it in other tools.",
            "https://platform.minimax.io/docs/m-plan/other-tools",
        ),
    ),
    hosted(
        ("alibaba", "Alibaba Model Studio"),
        Kind::OpenAi,
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        "https://www.alibabacloud.com/help/en/model-studio/get-api-key",
        key(
            "DASHSCOPE_API_KEY",
            "https://modelstudio.console.alibabacloud.com/ap-southeast-1/settings/api-key",
            "",
        ),
        fact(
            "You pay per token. New accounts get a free amount for 90 days; afterwards it is charged, unless you switch on \
             Free Quota Only.",
            "https://www.alibabacloud.com/help/en/model-studio/new-free-quota",
        ),
    )
    .data(
        "Not used for training. Calls are stored.",
        "https://www.alibabacloud.com/help/en/model-studio/privacy-notice",
    )
    .note(
        "This is the Singapore region, and only keys made there work. For another region, enter its address as your own \
         server.",
        "https://www.alibabacloud.com/help/en/model-studio/compatibility-of-openai-with-dashscope",
    ),
    hosted(
        ("together", "Together AI"),
        Kind::OpenAi,
        "https://api.together.ai/v1",
        "https://docs.together.ai/docs/inference/openai-compatibility",
        key(
            "TOGETHER_API_KEY",
            "https://api.together.ai/settings/projects/~current/api-keys",
            "",
        ),
        fact(
            "You pay per token from credits, and buy at least 15 dollars of them first.",
            "https://docs.together.ai/docs/quickstart",
        ),
    )
    .data(
        "New accounts: nothing is stored unless you switch it on.",
        "https://docs.together.ai/docs/administration/privacy",
    ),
    hosted(
        ("fireworks", "Fireworks AI"),
        Kind::OpenAi,
        "https://api.fireworks.ai/inference/v1",
        "https://docs.fireworks.ai/tools-sdks/openai-compatibility",
        key(
            "FIREWORKS_API_KEY",
            "https://app.fireworks.ai/settings/users/api-keys",
            "",
        ),
        fact("You pay per token.", "https://docs.fireworks.ai/serverless/pricing"),
    )
    .data(
        "Open models: neither logged nor stored.",
        "https://docs.fireworks.ai/guides/security_compliance/data_handling",
    ),
    hosted(
        ("cerebras", "Cerebras"),
        Kind::OpenAi,
        "https://api.cerebras.ai/v1",
        "https://inference-docs.cerebras.ai/resources/openai",
        key("CEREBRAS_API_KEY", "https://cloud.cerebras.ai", ""),
        fact(
            "You pay per token from credits. New accounts get 5 dollars for 30 days once they add a way to pay.",
            "https://inference-docs.cerebras.ai/support/rate-limits",
        ),
    ),
    hosted(
        ("nvidia", "NVIDIA"),
        Kind::OpenAi,
        "https://integrate.api.nvidia.com/v1",
        "https://docs.api.nvidia.com/nim/reference/llm-apis",
        key("NVIDIA_API_KEY", "https://build.nvidia.com", ""),
        fact(
            "Trial credits, for testing and evaluation only, not for production. More needs a subscription.",
            "https://assets.ngc.nvidia.com/products/api-catalog/legal/NVIDIA%20API%20Trial%20Terms%20of%20Service.pdf",
        ),
    )
    .data(
        "The trial terms forbid confidential and personal data. Content may be logged to look for abuse.",
        "https://assets.ngc.nvidia.com/products/api-catalog/legal/NVIDIA%20API%20Trial%20Terms%20of%20Service.pdf",
    ),
    Provider {
        need: Some(Need {
            var: "CLOUDFLARE_ACCOUNT_ID",
            name: "Account ID",
            page: "https://developers.cloudflare.com/workers-ai/get-started/rest-api/",
        }),
        ..hosted(
            ("cloudflare", "Cloudflare Workers AI"),
            Kind::OpenAi,
            "https://api.cloudflare.com/client/v4/accounts/{}/ai/v1",
            "https://developers.cloudflare.com/workers-ai/configuration/open-ai-compatibility/",
            key(
                "CLOUDFLARE_API_KEY",
                "https://developers.cloudflare.com/workers-ai/get-started/rest-api/",
                "",
            ),
            fact(
                "10,000 neurons a day are free. On a paid plan, more is charged.",
                "https://developers.cloudflare.com/workers-ai/platform/pricing/",
            ),
        )
        .data(
            "Not kept, and not used for training.",
            "https://developers.cloudflare.com/workers-ai/platform/data-usage/",
        )
        .free(
            FreeModels::All,
            fact(
                "10,000 neurons a day at no charge, for all models together.",
                "https://developers.cloudflare.com/workers-ai/platform/pricing/",
            ),
            fact(
                "On the free plan it stops there until the next day. On a paid plan, more is charged.",
                "https://developers.cloudflare.com/workers-ai/platform/pricing/",
            ),
            fact(
                "Not kept, and not used for training.",
                "https://developers.cloudflare.com/workers-ai/platform/data-usage/",
            ),
        )
    },
    Provider {
        // "GET https://opencode.ai/inference/v1/models lists OpenCode Models": opencode.ai/docs/console/api/models
        list_at: Some("https://opencode.ai/inference/v1"),
        ..hosted(
            ("zen", "OpenCode Zen"),
            // "every text model also works through the other APIs": opencode.ai/docs/zen
            Kind::OpenAi,
            "https://opencode.ai/inference/openai/v1",
            "https://opencode.ai/docs/console/api/inference/",
            key("OPENCODE_API_KEY", "https://opencode.ai/console", "oc_sk_"),
            fact(
                "You pay per request from credits.",
                "https://opencode.ai/docs/zen/",
            ),
        )
        .data(
            "Its providers do not train on it. Some models are kept for up to 55 days to look for abuse.",
            "https://opencode.ai/docs/zen/#privacy",
        )
        .note(
            "The free models of OpenCode only work in OpenCode itself. To use them, start your own OpenCode as a guest.",
            "https://opencode.ai/docs/zen/",
        )
    },
    Provider {
        id: OLLAMA,
        name: "Ollama",
        ways: &[Way::Local],
        kind: Kind::OpenAi,
        base_url: "",
        docs: "https://docs.ollama.com/api/openai-compatibility",
        list_at: None,
        key: None,
        need: None,
        cost: LOCAL_COST,
        free: None,
        data: None,
        note: Some(fact(
            "Models that Ollama calls cloud models run on its servers, need an account there and have limits.",
            "https://docs.ollama.com/cloud",
        )),
    },
    Provider {
        id: LOCAL,
        name: "Local server",
        ways: &[Way::Local],
        kind: Kind::OpenAi,
        base_url: "",
        docs: "https://lmstudio.ai/docs/developer/openai-compat",
        list_at: None,
        key: None,
        need: None,
        cost: fact(
            "Free: LM Studio, llama.cpp, vLLM, SGLang, Jan or Docker Model Runner on this machine.",
            "https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md",
        ),
        free: None,
        data: None,
        note: None,
    },
    Provider {
        id: OWN,
        name: "Your own address",
        ways: &[Way::OwnAddress],
        kind: Kind::OpenAi,
        base_url: "",
        docs: "",
        list_at: None,
        key: None,
        need: None,
        cost: fact("Up to whoever runs the server.", ""),
        free: None,
        data: None,
        note: None,
    },
];

/// By id, such as "mistral".
pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

/// What is wrong with a key, before it is sent or kept anywhere.
pub fn key_problem(provider: &Provider, key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return Some("No key was given.".into());
    }
    if key.contains(|c: char| c.is_whitespace() || c.is_control()) || !key.is_ascii() {
        return Some(
            "That is not a key: it has spaces or other characters in it that no key has.".into(),
        );
    }
    let other = PROVIDERS.iter().find(|o| {
        o.id != provider.id
            && o.key
                .is_some_and(|k| !k.start.is_empty() && key.starts_with(k.start))
    })?;
    Some(format!(
        "That looks like a key for {}, not for {}.",
        other.name, provider.name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_entry_is_complete_and_has_its_pages() {
        let (mut ids, mut vars) = (HashSet::new(), HashSet::new());
        for p in PROVIDERS {
            assert!(ids.insert(p.id), "{} is there twice", p.id);
            assert!(
                p.id.bytes().all(|b| b.is_ascii_lowercase()),
                "{} goes before a slash",
                p.id
            );
            assert!(!p.ways.is_empty() && !p.name.is_empty());
            assert_eq!(p.has(Way::Key), p.key.is_some(), "{}", p.id);
            if let Some(k) = p.key {
                assert!(vars.insert(k.var), "{}", k.var);
                assert!(p.base_url.starts_with("https://"), "{}", p.id);
                assert!(!p.base_url.ends_with('/'), "{}", p.id);
            }
            assert_eq!(p.base_url.contains("{}"), p.need.is_some(), "{}", p.id);
            let facts = [Some(p.cost), p.data, p.note].into_iter().flatten();
            let free = p.free.iter().flat_map(|f| [f.offer, f.limits, f.data]);
            for f in facts.chain(free).filter(|_| p.id != OWN) {
                assert!(f.page.starts_with("https://"), "{}: {f:?}", p.id);
                assert!(!f.text.is_empty() && !f.text.contains("  "), "{f:?}");
            }
            assert!(p.id == OWN || p.docs.starts_with("https://"), "{}", p.id);
        }
    }

    /// Both read the same variables, so they must send a key to the same place.
    #[test]
    fn agrees_with_the_model_clients() {
        let mut shared = 0;
        for p in PROVIDERS.iter().filter(|p| p.key.is_some()) {
            let Some(var) = rw_llm::keys::variable(p.id) else {
                continue;
            };
            shared += 1;
            assert_eq!(p.key.unwrap().var, var);
            let name = format!("{}/m", p.id);
            let c = rw_llm::from_lookup(Some(&name), |n| (n == var).then(|| "k".into())).unwrap();
            assert_eq!((c.kind, c.base_url.as_str()), (p.kind, p.base_url));
        }
        assert_eq!(shared, 6);
    }

    #[test]
    fn free_is_only_what_the_pages_call_free() {
        let gemini = provider("gemini").unwrap();
        for (model, free) in [
            ("gemini-3.8-flash", true),
            ("gemini-3.1-flash-lite", true),
            ("gemma-4-31b-it", true),
            ("gemini-4-carbon", false),
            ("gemini-4-neon", false),
            ("gemini-3.1-pro-preview", false),
            ("gemini-3.1-flash-lite-image", false),
            ("gemini-3.8-flash-tts", false),
        ] {
            assert_eq!(gemini.is_free(model, false), free, "{model}");
        }
        let router = provider(OPENROUTER).unwrap();
        assert!(router.is_free("a/b:free", true) && !router.is_free("a/b", false));
        assert!(!provider("openai").unwrap().is_free("gpt-6-luna", true));
        let zai = provider("zai").unwrap();
        assert!(zai.is_free("glm-4.7-flash", false) && !zai.is_free("glm-5.4", false));
        // A name that only begins the same is another, paid model.
        assert!(!zai.is_free("glm-4.7-flashx", false));
    }

    #[test]
    fn zen_offers_only_what_others_may_use() {
        let zen = provider("zen").unwrap();
        assert!(zen.allows("glm-5.3") && !zen.allows("jev-1.13-free") && !zen.allows("big-pickle"));
        assert!(provider("openrouter").unwrap().allows("x-free"));
    }

    #[test]
    fn mistakes_are_seen_before_anything_is_sent() {
        let p = |id| provider(id).unwrap();
        assert_eq!(key_problem(p("anthropic"), "sk-ant-api03-x"), None);
        assert_eq!(key_problem(p("openai"), " sk-proj-x\n"), None);
        for (id, key, says) in [
            ("openai", "sk-ant-x", "Anthropic"),
            ("mistral", "gsk_x", "Groq"),
            ("openai", "two words", "not a key"),
            ("openai", "schlüssel", "not a key"),
            ("openai", "a\u{1b}[201~", "not a key"),
            ("openai", " ", "No key"),
        ] {
            assert!(key_problem(p(id), key).unwrap().contains(says), "{key}");
        }
    }
}
