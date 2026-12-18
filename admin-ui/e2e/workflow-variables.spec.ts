import { createClient } from '@connectrpc/connect'
import { createTestTransport } from './transport'
import { expect, test } from '@playwright/test'
import { AuthService } from '../src/gen/wormation/v1/auth_pb'
import { FlowService } from '../src/gen/wormation/v1/flow_pb'
import { DataSide, RunService } from '../src/gen/wormation/v1/run_pb'
import { VersionService } from '../src/gen/wormation/v1/version_pb'

test('create false by keyboard, use it in a node and recover a concurrent edit', async ({page,baseURL}) => {
  if (!baseURL) throw new Error('Missing fixture URL')
  const transport = createTestTransport(baseURL)
  const account = { email:'smoke@example.test',password:'browser-smoke-password' }
  const login = async () => ({headers:{ Authorization:`Bearer ${(await createClient(AuthService,transport).login(account)).token}` }})
  const caller=await login()
  const other=await login()
  const flows=createClient(FlowService,transport)
  const variables=createClient(VersionService,transport)
  const runs=createClient(RunService,transport)
  const {flow}=await flows.saveFlow({flow:{name:'Remember a flag',nodes:[
    {id:'start',type:'trigger.start',configJson:'{}'},
    {id:'read',type:'core.variable',configJson:'{"name":"pending"}',x:300},
  ],edges:[{from:'start',to:'read'}]}},caller)
  if (!flow) throw new Error('Missing flow')
  const scope={flowId:flow.id}
  await page.goto(`/flows/${flow.id}`)
  await page.getByLabel('Email',{exact:true}).fill(account.email)
  await page.getByLabel('Password',{exact:true}).fill(account.password)
  await page.getByRole('button',{name:'Sign in',exact:true}).press('Enter')
  await page.locator('.rm-node').filter({hasText:'Variable'}).locator('.node-tile').dblclick()
  const opener=page.getByRole('button',{name:'Manage variables'})
  await opener.press('Enter')
  const panel=page.getByRole('dialog',{name:'Variables',exact:true})
  const search=panel.getByLabel('Search or create variable')
  await search.pressSequentially('flag')
  await panel.getByText('Create ‘flag’').press('Enter')
  const type=panel.getByLabel('Value type')
  await type.press('b')
  await expect(panel.getByRole('switch')).toHaveAttribute('aria-checked','false')
  const save=panel.getByRole('button',{name:/Save .*Test runs · flag/})
  await save.press('Enter')
  await expect(panel.getByText('Saved.')).toBeVisible()
  const stored=await variables.getWorkflowVariable({scope,name:'flag'},caller)
  expect(stored.valueJson).toBe('false')
  expect((await variables.getWorkflowVariable({scope:{...scope,live:true},name:'flag'},caller)).found).toBe(false)
  await panel.getByRole('button',{name:'Use in node',exact:true}).press('Enter')
  await expect(opener).toBeFocused()
  await page.getByRole('button',{name:'Save draft*',exact:true}).press('Enter')
  await expect(page.getByRole('button',{name:'Save draft',exact:true})).toBeVisible()
  const {flow:saved}=await flows.getFlow({id:flow.id},caller)
  const {runId}=await runs.startRun({flowId:flow.id,draft:saved,inputJson:'{}'},caller)
  await expect.poll(async()=> (await runs.getRun({runId},caller)).state?.run?.status).toBe('succeeded')
  expect(JSON.parse((await runs.getNodeData({runId,nodeId:'read',side:DataSide.OUTPUT},caller)).itemsJson)).toEqual([{variable:{found:true,value:false,revision:stored.revision}}])
  for (let i=0;i<51;i++) await variables.setWorkflowVariable({scope,name:`a${i}`,valueJson:'null'},other)
  await opener.press('Enter')
  await expect(panel.getByText('More names')).toBeVisible()
  await search.pressSequentially('flag')
  await panel.getByRole('button',{name:/^flag · boolean/}).press('Enter')
  await panel.getByRole('switch').press('Space')
  await variables.setWorkflowVariable({scope,name:'flag',valueJson:'null',revision:stored.revision},other)
  await save.press('Enter')
  await expect(panel.getByText('Latest stored value')).toBeVisible()
  await expect(panel.getByRole('switch')).toHaveText('true')
  await panel.getByText('Keep my draft').press('Enter')
  await save.press('Enter')
  await expect(panel.getByText('Saved.')).toBeVisible()
  expect((await variables.getWorkflowVariable({scope,name:'flag'},other)).valueJson).toBe('true')
})
