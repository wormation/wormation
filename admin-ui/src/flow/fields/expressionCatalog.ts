import { flowClient } from '@/api/client'
import type { ListExpressionFunctionsResponse } from '@/gen/wormation/v1/flow_pb'

let catalog: Promise<ListExpressionFunctionsResponse> | undefined

export function expressionCatalog() {
  catalog ??= flowClient.listExpressionFunctions({}).catch((error: unknown) => {
    catalog = undefined
    throw error
  })
  return catalog
}
