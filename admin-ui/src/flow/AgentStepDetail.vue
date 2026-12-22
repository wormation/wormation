<script setup lang="ts">
import { computed } from 'vue'
import JsonView from '@/components/JsonView.vue'
import { record } from './fields/agentLibrary'

const props=defineProps<{step:string}>()
const data=computed(()=>{
  const value:unknown=JSON.parse(props.step)
  return record(value)?value:{}
})
const message=computed(()=>record(data.value.message)?data.value.message:{})
const tool=computed(()=>record(data.value.tool)?data.value.tool:undefined)
const usage=computed(()=>record(data.value.usage)?data.value.usage:undefined)
const calls=computed(()=>Array.isArray(message.value.calls)?message.value.calls.filter(record):[])
function format(v:unknown){
  if(typeof v==='string'){
    try {return JSON.stringify(JSON.parse(v),null,2)}catch{return v}
  }
  return JSON.stringify(v,null,2)
}
</script>
<template>
  <div class="space-y-2 text-sm wrap-anywhere">
    <p v-if="tool">
      <strong v-if="record(tool.skill)">Loaded {{ tool.skill.name }} · {{ tool.skill.revision ? `v${tool.skill.revision}` : 'draft' }}</strong>
      <strong v-else>{{ tool.alias }} · {{ tool.sample?'Sample reply':tool.outcome }}</strong>
      · {{ tool.duration_ms }} ms {{ tool.protocol }}
    </p>
    <strong v-else>{{ message.role==='user'?'Input':calls.length?'Model requested tools':'Model response' }}</strong>
    <div
      v-for="(call,i) in calls"
      :key="i"
    >
      {{ call.name }}
      <JsonView
        :text="format(call.arguments)"
        class="whitespace-pre-wrap text-xs"
      />
    </div>
    <pre
      v-if="message.text || (message.content && !tool?.skill)"
      class="whitespace-pre-wrap text-xs"
    >{{ format(message.text || message.content) }}</pre>
    <p
      v-if="usage"
      class="text-xs text-muted-foreground"
    >
      {{ usage.input_tokens }} input · {{ usage.output_tokens }} output tokens
      <template v-if="typeof usage.cost_micros==='number'">
        · ${{ (usage.cost_micros/1000000).toFixed(6) }}
      </template>
    </p>
    <details>
      <summary class="cursor-pointer text-xs text-muted-foreground">
        Raw JSON
      </summary>
      <JsonView
        :text="format(data)"
        class="whitespace-pre-wrap text-xs"
      />
    </details>
  </div>
</template>
