import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Flows → Overview → Data Flow Map to see how published flows connect to other systems. The map shows configured paths, including flows that have never run.',
  sections: [
    {
      id: 'explore',
      title: 'Follow a connection',
      steps: [
        'The map loads all published flows automatically. Search by flow or system while it loads. Choose Active only to hide inactive flows. Pause keeps the partial map visible. Resume continues loading.',
        'Choose Plugins only to find plugin connections. Search for a package or exported node type. Open the flow to see plugin versions, development links, server directory plugins and unavailable steps.',
        'Select a system to find other flows using it. Select a line or choose an operation in Connections to zoom to the connection and see the responsible nodes. Close the selection to fit the map again.',
        'Use 1:1 to read nearby nodes at 100% zoom. On a phone, choose Connections to jump to the list. On a wide screen, Hide connections makes more room for the map.',
        'Full screen keeps the filters and selection available. Press Escape or choose Exit full screen to return.',
        'Select a flow to follow named ports through branches and joins. Expand steps to inspect intermediate transformations. Open node takes you to the current draft. If the step has been removed, the flow opens instead.',
        'Choose All flows to return to the complete overview, or use browser Back to restore the previous filters. Refresh after publishing changes.',
      ],
    },
    {
      id: 'directions',
      title: 'Read the arrows',
      paragraphs: [
        'Events and reads point into a flow. Writes point out. An HTTP request and its possible response have separate arrows. A dashed dependency identifies a call or error handler. Uses means the direction is unknown.',
        'A declared plugin callback is an event source. Plugin actions show Uses because their names alone cannot tell you whether they read or write.',
        'Connection names and grouping require access to credentials. Hidden and dynamic destinations appear separately. A shared connection does not prove that two flows exchange the same records.',
        'Check the warnings for missing metadata. Conditions determine which paths run. To investigate an actual run, open Executions.',
      ],
    },
  ],
} satisfies GuideArticle
