import type { GuideArticle } from '../topics'

export default {
  intro: 'MCP servers provide tools to agents in your tenant. For clients that access Wormation, open Account → MCP connections.',
  sections: [
    { title: 'Check a server', steps: [
      'An administrator can add an MCP Server credential with a Streamable HTTP URL and optional bearer token. OAuth sign-in is unavailable.',
      'Select Check connection to see the negotiated protocol and tools. Expand a tool to inspect its parameters. A read-only hint comes from the server and does not guarantee safety.',
      'Choose Check bindings to find saved agents whose pins no longer match. Open each flow and review the new definition in Edit tool. Checks expire after five minutes.',
    ], figures:[{
      file:'mcp-check.png',width:672,height:654,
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
