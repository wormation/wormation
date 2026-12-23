#!/bin/sh
# Runs a disposable OpenLDAP server with two people and one group. Use it in a container only.
set -e
apt-get update -qq
echo 'slapd slapd/no_configuration boolean true' | debconf-set-selections
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends slapd >/dev/null
mkdir -p /data
cat >/tmp/slapd.conf <<'CONF'
include /etc/ldap/schema/core.schema
include /etc/ldap/schema/cosine.schema
include /etc/ldap/schema/inetorgperson.schema
modulepath /usr/lib/ldap
moduleload back_mdb
access to attrs=userPassword by anonymous auth
access to * by users read
database mdb
suffix "dc=example,dc=test"
rootdn "cn=reader,dc=example,dc=test"
rootpw fixture-password
directory /data
CONF
cat >/tmp/seed.ldif <<'LDIF'
dn: dc=example,dc=test
objectClass: dcObject
objectClass: organization
o: Example
dc: example

dn: uid=zoe,dc=example,dc=test
objectClass: inetOrgPerson
uid: zoe
cn:: Wm/DqyBNw7xsbGVy
sn:: TcO8bGxlcg==
mail: zoe@example.test

dn: uid=ada,dc=example,dc=test
objectClass: inetOrgPerson
uid: ada
cn: Ada
sn: Ada
mail: ada@example.test

dn: cn=approvers,dc=example,dc=test
objectClass: groupOfNames
cn: approvers
member: uid=zoe,dc=example,dc=test
LDIF
slapadd -q -f /tmp/slapd.conf -l /tmp/seed.ldif
exec slapd -f /tmp/slapd.conf -h ldap://0.0.0.0:389 -d stats
