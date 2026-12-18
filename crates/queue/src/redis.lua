-- KEYS[1] is a single hash-tagged namespace. Never pass item data to this script.
local prefix, op = KEYS[1], ARGV[1]
local clock = redis.call('TIME')
local now = clock[1]*1000 + math.floor(clock[2]/1000)
local ready, delayed, inflight = prefix..'ready_tenants', prefix..'delayed', prefix..'inflight'
local function lane(e)
    return prefix..'t:'..e.tenant_id..':p'..e.priority
end
local function add(raw)
    local e = cjson.decode(raw)
    redis.call('RPUSH',lane(e),raw)
    redis.call('ZADD',ready,'NX',0,e.tenant_id)
end
local function counters(e)
    local base = prefix..'active:'..e.tenant_id
    return base,base..':'..e.flow_id
end
local function release(id,retry)
    local raw = redis.call('HGET',prefix..'leases',id)
    if not raw then return end
    local e = cjson.decode(raw)
    local tenant,flow = counters(e)
    for _,key in ipairs({tenant,flow}) do
        if redis.call('DECR',key)<=0 then redis.call('DEL',key) end
    end
    if e.admission_key~=cjson.null then
        redis.call('DEL',flow..':'..e.admission_key)
    end
    redis.call('HDEL',prefix..'leases',id)
    redis.call('ZREM',inflight,id)
    if retry then add(raw) end
end
if op=='enqueue' then
    for i=2,#ARGV,3 do
        if redis.call('SET',prefix..'seen:'..ARGV[i],1,'NX','EX',300) then
            local due = tonumber(ARGV[i+1])
            if due>now then redis.call('ZADD',delayed,due,ARGV[i+2])
            else add(ARGV[i+2]) end
        end
    end
    redis.call('PUBLISH',prefix..'wake','1')
elseif op=='claim' then
    for _,raw in ipairs(redis.call('ZRANGEBYSCORE',delayed,'-inf',now,'LIMIT',0,64)) do
        redis.call('ZREM',delayed,raw)
        add(raw)
    end
    for _,t in ipairs(redis.call('ZRANGE',ready,0,31)) do
        redis.call('ZREM',ready,t)
        for p=0,3 do
            local list = prefix..'t:'..t..':p'..p
            for i=1,math.min(16,redis.call('LLEN',list)) do
                local raw = redis.call('LPOP',list)
                local e = cjson.decode(raw)
                local tenant,flow = counters(e)
                local function full(key,cap)
                    return cap~=cjson.null and tonumber(redis.call('GET',key) or '0')>=cap
                end
                if full(tenant,e.tenant_max_concurrent) or full(flow,e.flow_max_concurrent)
                   or (e.admission_key~=cjson.null and redis.call('EXISTS',flow..':'..e.admission_key)==1) then
                    redis.call('ZADD',delayed,now+100,raw)
                else
                    redis.call('INCR',tenant)
                    redis.call('INCR',flow)
                    if e.admission_key~=cjson.null then redis.call('SET',flow..':'..e.admission_key,ARGV[2]) end
                    redis.call('HSET',prefix..'leases',ARGV[2],raw)
                    redis.call('ZADD',inflight,now+tonumber(ARGV[3]),ARGV[2])
                    redis.call('ZADD',ready,redis.call('INCR',prefix..'clock'),t)
                    return raw
                end
            end
            if redis.call('LLEN',list)>0 then redis.call('ZADD',ready,redis.call('INCR',prefix..'clock'),t) end
        end
    end
elseif op=='heartbeat' then
    if not redis.call('ZSCORE',inflight,ARGV[2]) then return redis.error_reply('lease expired') end
    redis.call('ZADD',inflight,'XX',now+tonumber(ARGV[3]),ARGV[2])
elseif op=='release' or op=='return' then
    release(ARGV[2],op=='return')
    if redis.call('ZCARD',ready)>0 then redis.call('PUBLISH',prefix..'wake','1') end
elseif op=='recover' then
    for _,id in ipairs(redis.call('ZRANGEBYSCORE',inflight,'-inf',now,'LIMIT',0,64)) do release(id,true) end
    local live={}
    for _,raw in ipairs(redis.call('HVALS',prefix..'leases')) do
        table.insert(live,cjson.decode(raw).run_id)
    end
    return live
end
