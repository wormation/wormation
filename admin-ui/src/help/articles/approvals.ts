import type { GuideArticle } from '../topics'

export default {
  intro: 'Review decisions a workflow is waiting for and see the status of requests assigned to you.',
  sections: [
    { title: 'Browse your approvals', paragraphs: ['Pending opens first. Completed includes approvals, rejections and custom decisions. Expired & cancelled shows timed-out requests and requests closed with their run. You can read past reviews while their executions are retained.', 'Each tab lists up to 30 requests per page, newest first. Use the controls below the list to go to the first, previous or next page. Switching tabs starts on page 1 and keeps the run filter. Choose Show approvals for all runs to remove it.'] },
    { title: 'Find new requests', paragraphs: ['The Approvals count shows pending decisions for you in the active tenant, including manual tests. It refreshes every 15 seconds while the app is visible. Reading a request leaves it pending. A question mark means the count is unavailable.', 'Choose Notification settings to enable push or email for new production requests. If you have started a decision, Show new approvals opens another tab so you can keep your answers. Alerts open the exact assignment after sign-in. If the link is unavailable, check the active tenant.'] },
    { title: 'Review and decide', steps: ['Select an assignment. Check the revision and deadline. Publishing a new version leaves a waiting request on its original revision.', 'Read the request and compare the connected steps. View execution opens the frozen run. Later conditions may change which steps actually execute.', 'Choose an outcome and fill in its fields. Switching decisions or cancelling clears your answers. Timeout happens automatically.', 'Choose Review decision. Check the destinations and answers, then confirm. Edit decision takes you back without submitting.'] },
    { title: 'Configure an Approval', paragraphs: [
      'Set a member email, prompt and timeout. A run deadline can stop the run earlier. Upgrade the draft to Approval v2 to add descriptions, details and up to four connected decisions. Expressions use the first item when the request opens.',
      'Select One response per batch before adding inputs. Update downstream mappings to read decision.answers and the original items array. Publication review counts pending production requests across revisions.',
      'In Node details, drag the handle beside a custom decision, input or single-choice option, or focus it and press Up or Down. Outputs move with their decisions. Approve and Reject stay first and Timeout stays last. Pending requests keep their original order.',
    ] },
    { title: 'Review from a message', paragraphs: ['A review link opens Approvals for that run. Sign in as the assigned reviewer in the correct tenant. If the request has not opened yet, refresh the page. Only the first recorded decision applies.'] },
    { title: 'When a request is missing', paragraphs: ['Use Refresh if the workflow has just started. A run link only shows requests you are allowed to review. Completed requests display their recorded result instead of decision buttons.'] },
  ],
} satisfies GuideArticle
