<template>
  <nav
    aria-label="AI"
    class="flex flex-wrap gap-5 border-b text-sm"
  >
    <RouterLink
      v-for="[slug,label] in [['skills','Skills'],['mcp-servers','MCP servers'],['usage','Usage']]"
      :key="slug"
      :to="`/ai/${slug}`"
      class="border-b-2 border-transparent pb-2 text-muted-foreground hover:text-foreground"
      active-class="border-primary! text-foreground!"
    >{{ label }}</RouterLink>
  </nav>
</template>
