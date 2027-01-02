import type { GuideArticle } from '../topics'

export default {
  intro: 'Read and edit rows, import and export CSV files, follow links to other tables, and save filters and sorting as views your team can reopen.',
  sections: [
    {
      title: 'Import CSV rows',
      id: 'import-csv',
      steps: [
        'Choose Import CSV beside Add row. Select a UTF-8 file with column headers, up to 10,000 records, 64 columns and 10 MiB. Choose comma, semicolon or tab.',
        'Check the suggested columns. Assign each header to a different column or choose Ignore. Empty fields leave cells unset. Choose Preview to check all rows and see the first ten.',
        'Correct errors before importing. Unique columns reject duplicates within the file or against existing rows. Import appends all rows together. Active filters may hide them. If the connection drops, check the table before retrying.',
      ],
    },
    {
      title: 'Export CSV rows',
      id: 'export-csv',
      steps: [
        'Finish editing and choose Export CSV. Check the folder and table name. Viewers can also export. A table needs at least one column.',
        'Keep Current view to download every matching row across all pages in the current sort order, including unsaved changes to filters and sorting. Entire table downloads all rows in the order they were added. Your view stays open.',
        'Choose comma, semicolon or tab. Keep Protect spreadsheet formulas on for spreadsheets. It prefixes risky text such as +49 with an apostrophe. Turn it off only for trusted data that needs the original text.',
        'Choose Download CSV. Cancel stops the transfer. If the file exceeds 128 MiB and the browser has no save picker, narrow the filters or use a browser with a file save picker.',
        'Headers use column keys. Links use row IDs and choices use option keys. No matches produces just the header. On import, empty text and unset cells both become unset. Check the import limits, active choices and unique columns before re-importing.',
      ],
    },
    {
      title: 'Edit a cell',
      id: 'edit',
      steps: [
        'Select a cell to edit it, or focus it with the keyboard and press Enter. Press Enter to save a text edit, Tab to save and move to the next cell, or Escape to cancel.',
        'Use Add row to enter a new record at the end of the grid. If someone else edits the same row, use Reload row before you try again.',
        'Use marks or a number for Rating, pick a swatch or type a hex value for Color, and choose an option for Single select. Checkbox has three states: Empty, Checked, and Unchecked. Use Clear cell to return any of these fields to Empty.',
      ],
      figures: [{
        file: 'table-cell.png',
        width: 500,
        height: 115,
        alt: 'Requests table with the first Title cell open as a text field.',
        caption: 'A text cell opens an editor in the grid. Press Enter to save or Escape to cancel.',
      }],
    },
    {
      title: 'Add and browse records in a form',
      id: 'record-form',
      steps: [
        'Choose Add with form to fill in all fields of a new record. Save and new stores it and opens the next blank form. Save keeps the record open. Nothing is added to the table until you save.',
        'Choose the pencil at the end of a row, or select its row number, to open that record. If you can only view tables, choose the eye instead. Previous and Next follow the current filters and sort, including other pages.',
        'Fields you leave untouched stay empty. Choose Clear to empty a field that has a value. Deleting the text of a Short text or Long text field stores empty text instead.',
        'Press Ctrl+Enter (Cmd+Enter on macOS) to save. Closing the form or moving to another record asks before discarding unsaved changes. An edited record moves to its new position in the grid when you close the form.',
      ],
    },
    {
      title: 'Edit long text and JSON',
      id: 'edit-long-values',
      steps: [
        'Select a Long text or JSON cell and choose Open editor, or press Shift+F2 on the selected cell. Unsaved text from the cell moves into the dialog.',
        'JSON is indented and colored, and syntax errors are marked beside the line. Format tidies the whitespace and leaves the values alone.',
        'Choose Save or press Ctrl+Enter (Cmd+Enter on macOS). Clear cell leaves the cell empty, which differs from JSON null. If someone else changed the row, your text stays open until you choose Reload row.',
      ],
    },
    {
      title: 'Sort rows',
      id: 'sort',
      steps: [
        'Choose Sort in a column header for ascending order. Choose it again for descending, and once more to remove the sort.',
        'Choose Sort above the grid to combine up to three columns. Use the arrows to change which column counts first.',
        'Sorting covers every page, and empty cells come last. Single select follows the order of its options. JSON, Multi-select, Tags, Color and Link to table cannot be sorted. An edited row moves when you finish editing.',
      ],
    },
    {
      title: 'Save a view',
      id: 'views',
      steps: [
        'Choose Filters above the grid. Add conditions, then choose All (AND) or Any (OR). Use Add group to combine the two, such as Priority greater than 2 AND (Status starts with open OR Status ends with review).',
        'Choose Apply filters to update the grid from the first page, or Cancel to keep your current results. For a simple filter on one column, use Filter in the column header.',
        'Not equals, Not contains, Not starts with and Not ends with also show rows with an empty cell. Add Is not empty to hide them.',
        'Select Save as view, name the view, and select Save view. It keeps the current filters and sort. Reopen it from the table’s view selector, or choose All rows to clear both.',
      ],
      figures: [{
        file: 'table-view.png',
        width: 575,
        height: 184,
        alt: 'Requests table with one active filter and the Save as view button.',
        caption: 'After you apply a filter, Save as view stores it for later. The table still owns all the rows.',
      }],
    },
    {
      title: 'Manage columns',
      paragraphs: [
        'Tenant administrators can use the plus in the header to add a column. Enter a name and choose Save for a Short text column. For anything else, choose Change type, then browse a category or search all types. Words such as exact, website or relation work too.',
        'After you pick a type, its settings appear below the name, or on a second panel on small screens. You can try another type and come back without losing them. Long lists of options or swatches are split into pages. Existing rows start empty.',
        'Use Link to table when a field should select a record from another table.',
        'Use Multi-select to pick several predefined options. Renaming a label keeps the stored key. You can keep or remove archived options and filter by them. Use Tags for free-form entries. Press Enter or choose Add after each tag. Both fields accept up to 100 distinct entries.',
        'Clear selections saves an empty list (No selections). Clear cell leaves the cell unset. Is empty finds only unset cells. Contains any, Contains all and Contains none skip unset cells. A Standard index can speed up any and all. Collections cannot be unique or serve as conflict keys.',
        'Workflows use arrays of strings, with keys for Multi-select. In CSV, quote the JSON array and double its inner quotes, for example "[""urgent"",""red, blue""]". A blank field leaves the cell unset.',
        'Use Decimal for exact quantities. Set precision (1–38 total digits) and scale (fractional digits) when adding the column. Defaults are 19 and 4. Extra fractional digits cause an error. Percentage takes points: enter 12.5 for 12.5%. Duration takes whole milliseconds: 90061005 displays as 25:01:01.005.',
        'Use URL for an HTTP or HTTPS address. Choose Open URL, Compose email or Call beside a saved value to open it. Editing a cell leaves the link alone. UUID and IP address accept individual identifiers and hosts. External ID keeps spaces, case and leading zeros.',
        'Set the optional Index when you add a column, or change it later in Edit column. Choose Standard to speed up selective lookups or Unique to reject duplicates. Choose None to remove the index. The change applies when you save. If existing duplicates prevent Unique, nothing is saved and your edits stay open. Building blocks writes, and each index uses storage and adds work to writes. A table can have eight managed indexes. Links are indexed automatically.',
        'Email ignores case. Phone number ignores spaces, parentheses and hyphens. URL and External ID compare exactly. Short and Long text ignore case for Equals and Unique, but Upsert keys match literally. Clear a value to release it; any number of rows can have an unset cell.',
        'Use Edit column to set a rating scale or glyph, add color swatches, change a Yes / No field to a checkbox, or organize single-select options. Lower a rating maximum only after updating any scores above the new maximum.',
        'Single-select keys are permanent after saving and are used in workflows. Archiving an option keeps existing cells and saved filters working but prevents new assignments. Restore it to make it available again.',
      ],
    },
  ],
} satisfies GuideArticle
