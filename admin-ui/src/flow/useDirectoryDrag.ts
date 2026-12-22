import { onBeforeUnmount, shallowRef, watch } from 'vue'

type DirectoryKind = 'flow' | 'table' | 'skill' | 'folder'

export type DirectoryItem<Kind extends DirectoryKind = 'flow' | 'folder'> = {
  kind: Kind
  id: string
  name: string
  parentId: string
}

const dragType = 'application/x-wormation-directory-item'

export function useDirectoryDrag<Kind extends DirectoryKind = 'flow' | 'folder'>({
  enabled, canDrop, isExpanded, expand, move,
}: {
  enabled: () => boolean
  canDrop: (item: DirectoryItem<Kind>, folderId: string) => boolean
  isExpanded: (folderId: string) => boolean
  expand: (folderId: string) => void
  move: (item: DirectoryItem<Kind>, folderId: string) => void | Promise<void>
}) {
  const draggedItem = shallowRef<DirectoryItem<Kind>>()
  const hoveredFolder = shallowRef<string>()
  let expandTimer: ReturnType<typeof setTimeout> | undefined

  function clearHover() {
    clearTimeout(expandTimer)
    hoveredFolder.value = undefined
  }

  function endDrag() {
    clearHover()
    draggedItem.value = undefined
  }

  function startDrag(event: DragEvent, item: DirectoryItem<Kind>) {
    if (!enabled() || !event.dataTransfer) {
      event.preventDefault()
      return
    }
    event.dataTransfer.setData(dragType, item.id)
    event.dataTransfer.effectAllowed = 'move'
    draggedItem.value = item
  }

  function hoverFolder(event: DragEvent, folderId: string, expandable: boolean) {
    const item = draggedItem.value
    if (!item || !event.dataTransfer?.types.includes(dragType) || !canDrop(item, folderId)) return
    event.preventDefault()
    event.dataTransfer.dropEffect = 'move'
    if (hoveredFolder.value === folderId) return

    clearHover()
    hoveredFolder.value = folderId
    if (expandable && !isExpanded(folderId)) {
      expandTimer = setTimeout(() => expand(folderId), 450)
    }
  }

  function leaveFolder(event: DragEvent, folderId: string) {
    if (hoveredFolder.value !== folderId) return
    if (event.currentTarget instanceof Node && event.relatedTarget instanceof Node
      && event.currentTarget.contains(event.relatedTarget)) return
    clearHover()
  }

  async function dropOnFolder(event: DragEvent, folderId: string) {
    const item = draggedItem.value
    if (!item) return
    event.preventDefault()
    const accepted = enabled() && event.dataTransfer?.getData(dragType) === item.id && canDrop(item, folderId)
    endDrag()
    if (accepted) await move(item, folderId)
  }

  watch(enabled, (value) => { if (!value) endDrag() }, { flush: 'sync' })
  onBeforeUnmount(endDrag)

  return { draggedItem, hoveredFolder, startDrag, endDrag, hoverFolder, leaveFolder, dropOnFolder }
}
