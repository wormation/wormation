import type { GuideArticle } from '../topics'

export default {
  intro: 'Write instructions in Markdown, then publish the version an AI Agent can use.',
  sections: [
    { title: 'Prepare a draft', steps: [
      'Enter a short name and describe when to use the skill in up to 1,024 characters. For a new skill, Upload skill also accepts .skill, .zip and SKILL.md. Include name and description in YAML front matter. Review any ignored keys. Scripts and includes are rejected.',
      'Write up to 16 KiB of instructions. Use Preview to check the formatting. Never include secrets.',
      'Add each required tool alias. Its purpose helps the person connecting the tool and stays out of the model request. The skill grants no access by itself.',
      'Save draft. If another editor saved changes, compare both texts and choose which version to keep. You can continue editing your copy before saving again.',
      'Select Skills or a folder in the breadcrumb above the editor to return to the list. If you have unsaved edits, cancel the prompt to keep editing or confirm to discard them.',
    ], figures: [{
      file: 'skill-editor.png', width: 1880, height: 510,
      alt: 'Skill instructions for order status requests, with a required lookup tool.',
      caption: 'Use the same alias in the instructions and the required tools list.',
    }] },
    { title: 'Edit with Flow Assistant', steps: [
      'If your tenant has enabled the assistant, choose Ask Flow Assistant. Try “Draft a skill for checking an order” or “Explain when this applies.”',
      'Check for secrets before choosing Send. The provider receives your question, recent conversation, current text and required tool aliases. Tool purposes stay private.',
      'Review the diff, then choose Apply or Discard. Undo reverts the applied text before further edits. Save draft when you are ready.',
    ], figures: [{
      file: 'skill-assistant.png', width: 1840, height: 421,
      alt: 'Flow Assistant suggests asking for confirmation after checking the order status.',
      caption: 'Apply changes the text in the editor. Save and publish separately.',
    }] },
    { title: 'Publish and reuse', paragraphs: [
      'Choose Publish, review the changes and confirm. After the first publication the name is fixed. Duplicate creates a separate draft under a new name in the same folder. Agents keep their current pins until you update each one.',
      'In History, choose two versions to compare them. Restore as draft copies a revision into the editor. Save and publish to make it available as a new revision. Used by shows references in flow drafts and published flows.',
    ] },
  ],
} satisfies GuideArticle
