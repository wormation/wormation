import type { GuideArticle } from '../topics'

export default {
  intro: 'Open Flows → Overview → Data Flow Map to see which published flows use the same database, API, mailbox or other system. The map shows configured connections, including flows that have never run.',
  sections: [
    {
      title: 'Find shared sources and destinations',
      paragraphs: [
        'Shared systems opens first. It shows each system that at least two flows use, together with those flows. An arrow from a flow to a system means the flow writes or sends data. An arrow from a system to a flow means the flow reads data or is triggered by it. A dashed line means the direction is unknown, for example for plugin actions.',
        'Two saved connections to the same host, port and database count as one system, even with different users. File servers and mailboxes stay separate for each user. Plugins such as Gmail or GitHub are grouped by account. A host name and its IP address count as two systems.',
      ],
      steps: [
        'Select a system on the map or in the list. Its flows are highlighted, and the list shows who writes, reads or sends requests.',
        'Check the table, topic, queue, folder or mailbox. Same table in 3 flows means these flows use exactly that table. Several writers means more than one flow writes to it. SQL query · table not known and Set at run time mean the map cannot tell.',
        'Select a table or folder to highlight only the flows that use it. Select a flow to highlight its systems and every flow that shares them.',
        'Limit the map to Sources, Destinations or one system type. AI providers are hidden until you turn them on, because many flows often share one.',
        'Choose Show all systems to include those used by just one flow.',
      ],
      figures: [{
        file: 'data-flow-map.png', width: 1240, height: 384,
        alt: 'Two flows connected to one PostgreSQL database, with the list showing that both use the same table.',
        caption: 'One flow writes to the shared database and another reads the same table.',
      }],
    },
    {
      id: 'explore',
      title: 'Follow a connection',
      steps: [
        'Choose Routes to see how data moves from one system to the next through your flows.',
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
        'Connection names, table names and grouping by connection require access to credentials. Without it, the map only groups literal web addresses and internal storage. A question mark means the endpoint is hidden, unspecified or dynamic. The card uses the published step name or plugin export. The flow name helps distinguish similar steps. Select the operation in System uses for details. A shared connection does not prove that two flows exchange the same records.',
        'Select the warning count next to the map totals to see which flows have missing metadata or unreadable definitions. Flows with the same warning are grouped together.',
        'Conditions determine which paths run. To investigate an actual run, open Executions.',
      ],
    },
  ],
} satisfies GuideArticle
