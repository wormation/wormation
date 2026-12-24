use super::*;

struct Argument {
    name: String,
    mode: String,
    ty: String,
}

fn out_type(ty: &str) -> Result<&'static ora::DbType, String> {
    Ok(match ty {
        "NUMBER" | "FLOAT" | "PLS_INTEGER" | "BINARY_INTEGER" => ora::DB_TYPE_NUMBER,
        "CHAR" | "VARCHAR2" | "NVARCHAR2" | "NCHAR" => ora::DB_TYPE_VARCHAR,
        "DATE" => ora::DB_TYPE_DATE,
        "TIMESTAMP" => ora::DB_TYPE_TIMESTAMP,
        "TIMESTAMP WITH TIME ZONE" => ora::DB_TYPE_TIMESTAMP_TZ,
        "TIMESTAMP WITH LOCAL TIME ZONE" => ora::DB_TYPE_TIMESTAMP_LTZ,
        "BOOLEAN" | "PL/SQL BOOLEAN" => ora::DB_TYPE_BOOLEAN,
        "REF CURSOR" => ora::DB_TYPE_CURSOR,
        "RAW" => ora::DB_TYPE_RAW,
        "CLOB" => ora::DB_TYPE_CLOB,
        "BLOB" => ora::DB_TYPE_BLOB,
        "JSON" => ora::DB_TYPE_JSON,
        "BINARY_FLOAT" => ora::DB_TYPE_BINARY_FLOAT,
        "BINARY_DOUBLE" => ora::DB_TYPE_BINARY_DOUBLE,
        _ => return Err("unsupported Oracle output type; use Run SQL".into()),
    })
}

impl Session {
    pub(super) fn routine(
        &self,
        s: &Statement,
        response: Response,
        output: &mut Output,
    ) -> Result<(), String> {
        let Kind::Routine {
            owner,
            package,
            name,
            modes,
            rows,
        } = &s.oracle
        else {
            unreachable!()
        };
        let procedure = matches!(response, Response::Procedure);
        self.timeout()?;
        // A no-argument procedure has no ALL_ARGUMENTS rows since Oracle 12c.
        let cursor=self.conn.query_named(
            "SELECT p.subprogram_id,p.pipelined,a.position,a.argument_name,a.in_out,a.data_type
             FROM all_procedures p LEFT JOIN all_arguments a ON p.object_id=a.object_id
               AND p.subprogram_id=a.subprogram_id AND a.data_level=0
             WHERE p.owner=:1 AND p.object_name=NVL(:2,:3)
               AND ((:2 IS NULL AND p.procedure_name IS NULL AND p.object_type IN ('FUNCTION','PROCEDURE'))
                    OR (:2 IS NOT NULL AND p.procedure_name=:3))
             ORDER BY p.subprogram_id,a.position FETCH FIRST 4097 ROWS ONLY",
             &[("1",owner),("2",package),("3",name)]).map_err(error)?;
        let mut overloads = BTreeMap::new();
        for (i, row) in cursor.enumerate() {
            if i >= 4096 {
                return Err("too many Oracle overloads; use Run SQL".into());
            }
            let row = row.map_err(error)?;
            let id = row.get::<usize>(0).map_err(error)?;
            let pipeline = row.get::<String>(1).map_err(error)? == "YES";
            let (_, ret, args) = overloads.entry(id).or_insert((pipeline, None, Vec::new()));
            let Some(pos) = row.get::<Option<usize>>(2).map_err(error)? else {
                continue;
            };
            let ty = row
                .get::<Option<String>>(5)
                .map_err(error)?
                .unwrap_or_default();
            if pos == 0 {
                *ret = Some(ty);
            } else {
                args.push(Argument {
                    name: row.get(3).map_err(error)?,
                    mode: row.get(4).map_err(error)?,
                    ty,
                });
            }
        }
        let mut matching = overloads.into_values().filter(|(_, ret, args)| {
            procedure == ret.is_none() && args.iter().map(|a| &a.mode).eq(modes)
        });
        let (pipeline, ret, args) = matching.next().ok_or(
            "no visible Oracle signature matches these argument modes; check case or use Run SQL",
        )?;
        if matching.next().is_some() {
            return Err("ambiguous Oracle overload; use Run SQL".into());
        }
        let db = Database::Oracle;
        let mut path = vec![db.quote(owner)?];
        if let Some(p) = package {
            path.push(db.quote(p)?);
        }
        path.push(db.quote(name)?);
        let mut params: Vec<Param> = Vec::new();
        let mut outputs = Vec::new();
        let mut inputs = s.params.iter();
        let mut slots = Vec::new();
        for arg in args {
            let idx = params.len() + 1;
            slots.push(db.marker(idx));
            let value: Param = if arg.mode == "OUT" {
                Box::new(out_type(&arg.ty)?)
            } else {
                let v = inputs.next().ok_or("missing Oracle argument")?;
                if v.is_null() {
                    Box::new(out_type(&arg.ty)?)
                } else {
                    param(v)?
                }
            };
            params.push(value);
            if arg.mode != "IN" {
                outputs.push((idx.to_string(), arg.name, arg.ty));
            }
        }
        let call = format!("{}({})", path.join("."), slots.join(", "));
        if pipeline && *rows {
            let names = named(&params);
            let cursor = self.query(
                &format!("SELECT * FROM TABLE({call})"),
                &binds(&names, &params),
            )?;
            return self.fetch(cursor, output, None, false).map(drop);
        }
        let block = if let Some(ty) = ret {
            if *rows != (ty == "REF CURSOR") {
                return Err("choose Return rows for Oracle cursors and pipelined functions, Scalar otherwise".into());
            }
            params.push(Box::new(out_type(&ty)?));
            outputs.push((params.len().to_string(), "result".into(), ty));
            format!("BEGIN :{} := {call}; END;", params.len())
        } else {
            format!("BEGIN {call}; END;")
        };
        let names = named(&params);
        self.timeout()?;
        let mut row = self
            .conn
            .execute_named(&block, &binds(&names, &params))
            .map_err(error)?
            .out_bind_data();
        let mut out = Map::new();
        let mut sets = Vec::new();
        let mut bytes = output.bytes;
        for (marker, name, ty) in outputs {
            let index = row
                .columns()
                .iter()
                .position(|c| c.name() == marker)
                .ok_or("missing Oracle output parameter")?;
            if ty == "REF CURSOR" {
                let cursor = row.take::<ora::Cursor>(index).map_err(error)?;
                if !procedure {
                    return self.fetch(cursor, output, None, false).map(drop);
                }
                let mut nested = Output {
                    bytes,
                    nested: output.nested + 1,
                    ..Default::default()
                };
                self.fetch(cursor, &mut nested, None, false)?;
                bytes = nested.bytes;
                output.nested += nested.rows.len();
                sets.push(Value::Array(nested.rows));
            } else {
                let value = self.value(&mut row, index, MAX_BYTES.saturating_sub(bytes))?;
                bytes += serde_json::to_vec(&value).map_err(|_| LIMIT)?.len();
                if bytes > MAX_BYTES {
                    return Err(LIMIT.into());
                }
                out.insert(name, value);
            }
        }
        output.push(if procedure {
            json!({"out":out,"resultSets":sets})
        } else {
            Value::Object(out)
        })
    }
}
