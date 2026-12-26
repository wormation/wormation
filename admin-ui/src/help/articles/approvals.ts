import type { GuideArticle } from '../topics'

export default {
  intro: 'Review decisions a workflow is waiting for and see the status of requests assigned to you.',
  sections: [
    { title: 'Review and decide', steps: ['Select an assignment. Check the revision and deadline. Publishing a new version leaves a waiting request on its original revision.', 'Read the request and compare the connected steps. View execution opens the frozen run. Later conditions may change which steps actually execute.', 'Choose an outcome and fill in its fields. Switching decisions or cancelling clears your answers. Timeout happens automatically.', 'Choose Review decision. Check the destinations and answers, then confirm. Edit decision takes you back without submitting.'] },
    { title: 'Configure an Approval', paragraphs: ['Set a member email, prompt and timeout. A run deadline can stop the run earlier. Upgrade the draft to Approval v2 to add descriptions, details and up to four connected decisions. Expressions use the first item when the request opens.', 'Select One response per batch before adding inputs. Update downstream mappings to read decision.answers and the original items array. Publication review counts pending production requests across revisions.'] },
    { title: 'Review from Discord', paragraphs: ['For v1, a linked Discord account can use the message buttons. The first recorded decision applies. For v2, sign in and open Approvals to review the context and submit your answers.'] },
    { title: 'When a request is missing', paragraphs: ['Use Refresh if the workflow has just started. A run link only shows requests you are allowed to review. Completed requests display their recorded result instead of decision buttons.'] },
  ],
} satisfies GuideArticle
