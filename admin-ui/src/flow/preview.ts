import type { InjectionKey,Ref } from 'vue'

export const agentPreview:InjectionKey<{available:Ref<boolean>;open:Ref<boolean>;drafts:Ref<string[]>}>=Symbol('agent preview')
