import type { GuideArticle } from '../topics'

export default {
  intro: 'Browse tenant tables that you can use both in the Admin UI and from an Internal Table node in a workflow. To look up a shared setting by key, open KV.',
  sections: [
    { title: 'Find tables and folders', steps: [
      'Use Folders to browse the directory and expand a folder to see what it contains. Tables without a folder appear under Unfiled.',
      'Switch to Flat list to see each table with its folder path. In either view, search by table name or folder path.',
      'Names are unique within each folder and within Unfiled, ignoring case and surrounding spaces. If a name is taken, choose a different name or destination. The original table stays in place.',
      'For a Link column or Internal Table node, search by name and folder together. Check the full path below the name. Links and flows follow the table ID when a table moves.',
    ] },
    { title: 'Organize tables', steps: ['If you can manage tables, choose New folder or use a folder’s actions to create a subfolder or a table inside it.', 'In Folders, drag a table or folder by its handle. Drop it on Unfiled to clear a table’s folder or move a folder to the top level.', 'From a table’s actions, choose Move to folder. From a folder’s actions, choose Edit folder to rename it or choose a new parent. Move its contents out before deleting it.'] },
    { title: 'Open or create a table', steps: ['Select the name of an existing table to open its rows and columns.', 'If you can manage tables, choose New table, enter a name, and choose Save. You can pick an icon when creating a table or change it later under Edit table.'] },
    {
      title: 'Choose a table icon',
      steps: [
        'Choose Icons or Emoji, then open All topics and type to find a topic. Select it to narrow the choices.',
        'To search across all topics, type a name or keyword in Search table icons. You can also paste an emoji.',
        'Select a choice or use Default table icon to reset it, then choose Save. The icon appears beside the table name in Tables, in the table header, and when selecting the table in a flow.',
      ],
    },
    { title: 'Choose column types', paragraphs: ['Choose a type that fits the value. Rating stores a score, Color stores a hex value, Checkbox presents a Yes / No field, and Single select stores one predefined option. Use Link to table for a relationship.'] },
  ],
} satisfies GuideArticle
