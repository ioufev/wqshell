# Shared by the Linux sidebar and process list. Embedded in a single-quoted awk program.
BEGIN {
    while ((getline passwd_line < "/etc/passwd") > 0) {
        split(passwd_line, account, ":")
        if (!(account[3] in accounts)) accounts[account[3]]=account[1]
    }
    close("/etc/passwd")
}
function request_uid(uid) {
    if (uid ~ /^[0-9]+$/ && !(uid in accounts) && !(uid in requested) && length(keys)<8192) {
        requested[uid]=1
        keys=keys " " uid
    }
}
function record_user(pid, uid, prefix, suffix,    file,line,fields,owner,inner,i) {
    # BusyBox may truncate names. Uid in status lists real, effective, saved and filesystem IDs.
    if (uid !~ /^[0-9]+$/) {
        file="/proc/" pid "/status"
        while ((getline line < file)>0) {
            if (line ~ /^Uid:/) {
                split(line,fields," ")
                uid=fields[3]
                break
            }
        }
        close(file)
    }
    if (uid in accounts || uid !~ /^[0-9]+$/) {
        print prefix (uid in accounts ? accounts[uid] : (uid=="" ? "—" : uid)) suffix
        return
    }
    request_uid(uid)
    file="/proc/" pid "/uid_map"
    while ((getline line < file)>0) {
        if (split(line,fields," ")!=3) continue
        if (fields[1]==0) owner=fields[2]
        if (uid+0>=fields[2]+0 && uid+0<fields[2]+fields[3])
            inner=sprintf("%.0f",uid-fields[2]+fields[1])
    }
    close(file)
    i=++pending
    before_user[i]=prefix
    after_user[i]=suffix
    effective[i]=uid
    # A mapped root account is context, not the identity of every process.
    if (owner+0>0 && inner!="" && inner+0!=uid+0 && owner!=uid) {
        root_uid[i]=owner
        inside[i]=inner
        request_uid(owner)
    }
}
END {
    if (keys!="") {
        cmd="timeout 1 getent passwd" keys " 2>/dev/null"
        while ((cmd | getline passwd_line)>0) {
            split(passwd_line,account,":")
            if (account[3] in requested && account[1] ~ /^[^[:cntrl:]]+$/)
                accounts[account[3]]=account[1]
        }
        close(cmd)
    }
    for (i=1;i<=pending;i++) {
        uid=effective[i]
        label=uid
        if (uid in accounts) label=accounts[uid]
        else if (i in root_uid && root_uid[i] in accounts)
            label=accounts[root_uid[i]] " → UID " inside[i] " (" uid ")"
        print before_user[i] label after_user[i]
    }
}
