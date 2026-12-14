if vim.g.loaded_rextask then
    return
end
vim.g.loaded_rextask = true

local verbs = { 'toggle', 'show', 'hide', 'select', 'stop', 'close', 'close_finished', 'pick' }

vim.api.nvim_create_user_command('Rextask', function(args)
    local rextask = require('rextask')
    local verb = args.fargs[1] or 'toggle'
    local fn = rextask[verb]
    if not vim.tbl_contains(verbs, verb) or not fn then
        vim.notify('Rextask: unknown action ' .. verb, vim.log.levels.ERROR)
        return
    end
    if verb == 'pick' then
        fn({ mode = args.fargs[2] })
    else
        fn(args.fargs[2])
    end
end, {
    nargs = '*',
    desc = 'Control rextask windows in Rex',
    complete = function(arglead, line)
        local words = vim.split(line, '%s+')
        local choices = verbs
        if #words == 3 and words[2] == 'pick' then
            choices = { 'tasks', 'running' }
        elseif #words > 2 then
            return {}
        end
        return vim.tbl_filter(function(v) return vim.startswith(v, arglead) end, choices)
    end,
})
