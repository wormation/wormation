import type { GuideArticle } from '../topics'

export default {
  intro: 'MCP servers provide tools to agents in your tenant. For clients that access Wormation, open Account → MCP connections.',
  sections: [
    { title: 'Check a server', steps: [
      'As an administrator, choose Add server and enter a name and the Streamable HTTP URL. Leave Authentication set to No authentication for a public server. For a protected server, choose Bearer token and provide the token or a secret reference. OAuth sign-in is unavailable.',
      'Choose Test connection, then Save credential. To use a public endpoint instead of a saved token, add a separate server. Leaving a saved token blank keeps it.',
      'Search by name or host. The last check applies to this session. Administrators can edit or delete a server from its three-dot menu.',
      'Select the server name or Check connection to discover its protocol and tools. Expand a tool to inspect its parameters. A read-only hint comes from the server and does not guarantee safety.',
      'Choose Check bindings to find saved agents whose pins no longer match. Open each flow and review the new definition in Edit tool. Checks expire after five minutes.',
      'Select MCP servers at the top of the dialog or press Escape to return to the filtered list.',
    ], figures:[{
      file:'mcp-check.png',width:672,height:692,
      alt:'Order tools connection showing the lookup policy, input fields and example arguments.',
      caption:'Check the input fields and arguments before choosing Try tool.',
    }] },
    { title: 'Choose when to ask', paragraphs: [
      'Administrators can select Automatic for reviewed tools individually or together. New and changed tools default to Ask first. This applies only to Preview. Normal tests and published flows still call allowed tools directly.',
    ] },
    { title: 'Try a tool', paragraphs: [
      'With run access, enter a JSON object and choose Try tool. Confirm the server, tool and arguments. This makes one real, audited call. If its outcome is unknown, check the external service before trying again.',
    ] },
  ],
} satisfies GuideArticle
