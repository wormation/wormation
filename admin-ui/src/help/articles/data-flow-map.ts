import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Flows → Overview → Data Flow Map to see which systems your published flows connect. The map shows configured paths, including flows that have never run.',
  sections: [
    {
      id: 'explore',
      title: 'Follow a connection',
      steps: [
        'The map loads all published flows automatically. Search by flow or system while it loads. Choose Active only to hide inactive flows. Pause keeps the partial map visible. Resume continues loading.',
        'Choose Plugins only to find plugin connections. Search for a package or exported node type. Open the flow to see plugin versions, development links, server directory plugins and unavailable steps.',
        'Select a system to see its immediate neighbors and the flows using it. Choose Connected only to hide systems with no line to another visible system. Dashed lines count. Turn it off to see standalone systems again.',
        'Select a line or choose a route in Connections to see every contributing flow and the operations at both ends. System uses lists individual reads, writes and other operations. Close the selection to fit the map again.',
        'Use 1:1 to read nearby nodes at 100% zoom. On a phone, choose Connections to jump to the list. On a wide screen, Hide connections makes more room for the map.',
        'Full screen keeps the filters and selection available. Press Escape or choose Exit full screen to return.',
        'Choose a flow to see just its systems. Show steps reveals branches, joins and transformations. Systems only hides them again. Open node takes you to the current draft. If the step has been removed, the flow opens instead.',
        'Choose All flows to return to the complete overview, or use browser Back to restore the previous filters. Refresh after publishing changes.',
      ],
    },
    {
      id: 'directions',
      title: 'Read the arrows',
      paragraphs: [
        'An arrow connects an event, read or possible HTTP response to the next write or request. A dashed line shows a configured sequence with unknown data direction. Connections in opposite directions stay separate.',
        'Several flows can share one line. For example, an If step can send rows from a database to either an SFTP server or an email account. You see the database and both destinations. Show steps reveals which branch leads to each one.',
        'A declared plugin callback is an event source. Plugin actions show Uses because their names alone cannot tell you whether they read or write.',
        'Connection names and grouping require access to credentials. A question mark means the endpoint is hidden, unspecified or dynamic. The card uses the published step name or plugin export. The flow name helps distinguish similar steps. Select the operation in System uses for details. A shared connection does not prove that two flows exchange the same records.',
        'Select the warning count next to the map totals to see which flows have missing metadata or unreadable definitions. Flows with the same warning are grouped together.',
        'Conditions determine which paths run. To investigate an actual run, open Executions.',
      ],
    },
  ],
} satisfies GuideArticle
