'use strict'

const { execFileSync } = require('node:child_process')

module.exports.register = function () {
  const versions = new Map()

  this.on('playbookBuilt', ({ playbook }) => {
    const tags = execFileSync('git', ['tag', '--list', 'v*', '--sort=-version:refname'], {
      cwd: playbook.dir,
      encoding: 'utf8',
    })
    // Git sorts patches numerically, so the first stable tag wins for each line.
    // Earlier releases used the Rustmation component and were never on this site.
    const seen = new Set()
    for (const tag of tags.split('\n')) {
      const match = /^v((0|[1-9]\d*)\.(0|[1-9]\d*))\.(?:0|[1-9]\d*)$/.exec(tag)
      if (!match) continue
      const [, version, major, minor] = match
      if ((major === '0' && Number(minor) < 6) || seen.has(version)) continue
      seen.add(version)
      versions.set(tag, version)
    }
    playbook.content.sources[0].tags = [...versions.keys()]
  })

  this.on('contentAggregated', ({ contentAggregate }) => {
    // Keep distinct ref versions until aggregation so a new release tag
    // doesn't merge its pages with the checked-out preview.
    for (const component of contentAggregate) {
      if (!component.origins[0].tag) {
        component.version = 'next'
        continue
      }
      const version = versions.get(component.origins[0].tag)
      if (!version) continue
      component.version = version
      delete component.prerelease
    }
  })
}
