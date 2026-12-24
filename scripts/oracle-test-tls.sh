#!/usr/bin/env bash
# Inside the disposable full Oracle Free image. Create a test CA, a server
# certificate for localhost only, and a TCPS listener alongside the TCP one.
set -euo pipefail
cd "$ORACLE_HOME/network/admin"
mkdir test-wallet
cd test-wallet
pwd_test=WormationTest366
keytool() {
  "$ORACLE_HOME/jdk/bin/keytool" "$@" -storepass "$pwd_test" -keypass "$pwd_test" -storetype JKS -noprompt
}
keytool -genkeypair -keystore ca.jks -alias ca -dname CN=WormationTestCA -keyalg RSA -ext BC=ca:true
keytool -exportcert -keystore ca.jks -alias ca -rfc -file ca.pem
keytool -genkeypair -keystore db.jks -alias db -dname CN=localhost -keyalg RSA
keytool -certreq -keystore db.jks -alias db -file db.csr
keytool -gencert -keystore ca.jks -alias ca -infile db.csr -outfile db.pem -rfc -ext SAN=dns:localhost -ext EKU=serverAuth
keytool -importcert -keystore db.jks -alias ca -file ca.pem
keytool -importcert -keystore db.jks -alias db -file db.pem
orapki wallet create -wallet . -pwd "$pwd_test" -auto_login
orapki wallet jks_to_pkcs12 -wallet . -pwd "$pwd_test" -keystore db.jks -jkspwd "$pwd_test"
for file in ../listener.ora ../sqlnet.ora; do
  cat >> "$file" <<EOF
WALLET_LOCATION=(SOURCE=(METHOD=FILE)(METHOD_DATA=(DIRECTORY=$PWD)))
SSL_CLIENT_AUTHENTICATION=FALSE
EOF
done
sed -i '/PORT = 1521/a\      (ADDRESS = (PROTOCOL = TCPS)(HOST=)(PORT = 2484))' ../listener.ora
lsnrctl stop
lsnrctl start
sqlplus -s / as sysdba <<'EOF'
whenever sqlerror exit failure
alter system register;
EOF
