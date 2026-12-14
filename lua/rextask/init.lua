---Neovim front-end for the `rextask` CLI: tasks run in native Rex floating windows.
local M = {}

---@class rextask.Config
---@field bin string Path to the rextask executable
---@field bounds? string Default window bounds "x,y,w,h" (fractions of the Rex window)
---@field root fun(): string? Project directory for the mise task picker

---@class rextask.Opts
---@field bin? string Path to the rextask executable (default "rextask")
---@field bounds? string Default window bounds "x,y,w,h" (fractions of the Rex window)
---@field root? fun(): string? Project directory for the mise task picker (default: the current directory)

---@type rextask.Config
M.config = {
    bin = 'rextask',
    root = vim.fn.getcwd,
}

---@param opts? rextask.Opts
function M.setup(opts)
    opts = opts or {}
    vim.validate('bin', opts.bin, 'string', true)
    vim.validate('bounds', opts.bounds, 'string', true)
    vim.validate('root', opts.root, 'function', true)
    M.config = vim.tbl_extend('force', M.config, opts)
end

---True when Neovim runs inside Rex and the CLI is installed.
---@return boolean
function M.available()
    local block = vim.env.REX_BLOCK or vim.env.REX_SESSION
    return block ~= nil and block ~= '' and vim.fn.executable(M.config.bin) == 1
end

---Run `rextask <args>` asynchronously; errors are reported via vim.notify.
---@param args string[]
---@param on_done? fun(stdout: string)
function M.exec(args, on_done)
    local cmd = vim.list_extend({ M.config.bin }, args)
    vim.system(cmd, { text = true }, function(res)
        vim.schedule(function()
            if res.code ~= 0 then
                local msg = vim.trim(res.stderr or ''):gsub('^rextask: ', '')
                vim.notify(msg ~= '' and msg or ('rextask exited ' .. res.code), vim.log.levels.WARN, { title = 'rextask' })
            elseif on_done then
                on_done(res.stdout or '')
            end
        end)
    end)
end

---@alias rextask.Target string|{id?: string, key?: string} Task id, or the latest open task with this key

---@param verb string
---@param target? rextask.Target
local function target_cmd(verb, target)
    local args = { verb }
    if type(target) == 'string' then
        table.insert(args, target)
    elseif type(target) == 'table' then
        if target.id then
            table.insert(args, target.id)
        elseif target.key then
            vim.list_extend(args, { '--key', target.key })
        end
    end
    M.exec(args)
end

---Restore and focus a task window (default: most recent).
---@param target? rextask.Target
function M.show(target) target_cmd('show', target) end
---Minimize a task window to its capsule.
---@param target? rextask.Target
function M.hide(target) target_cmd('hide', target) end
---Show if minimized, minimize otherwise.
---@param target? rextask.Target
function M.toggle(target) target_cmd('toggle', target) end
---Send Ctrl-C to a running task.
---@param target? rextask.Target
function M.stop(target) target_cmd('stop', target) end
---Close a task window.
---@param target? rextask.Target
function M.close(target) target_cmd('close', target) end
---Close every finished task window.
function M.close_finished() M.exec({ 'close', '--finished' }) end

---@param cb fun(tasks: table[])
function M.list(cb)
    M.exec({ 'list', '--json' }, function(out)
        local ok, tasks = pcall(vim.json.decode, out, { luanil = { object = true, array = true } })
        if not ok then
            vim.notify('rextask list: ' .. tasks, vim.log.levels.WARN, { title = 'rextask' })
            tasks = {}
        end
        cb(tasks)
    end)
end

---Pick an open task window with vim.ui.select and show it.
function M.select()
    M.list(function(tasks)
        tasks = vim.tbl_filter(function(t) return t.window ~= 'closed' end, tasks)
        if #tasks == 0 then
            vim.notify('No open task windows', vim.log.levels.INFO, { title = 'rextask' })
            return
        end
        vim.ui.select(tasks, {
            prompt = 'rextask',
            format_item = function(t)
                local status = t.exit_code and t.exit_code ~= 0 and ('%s(%d)'):format(t.status, t.exit_code) or t.status
                return ('%-11s %-9s %s'):format(status, t.window, t.name)
            end,
        }, function(t)
            if t then M.show(t.id) end
        end)
    end)
end

---Open the task picker float (the `rextask_pick` action from Rex's init.lua).
---@param opts? {cwd?: string, mode?: 'tasks'|'running'}
function M.pick(opts)
    opts = opts or {}
    local rex = vim.env.REX_BIN_DIR and (vim.env.REX_BIN_DIR .. '/rex') or 'rex'
    local args = { rex, 'do', 'rextask_pick', 'cwd=' .. (opts.cwd or M.config.root() or vim.fn.getcwd()) }
    if opts.mode then table.insert(args, 'mode=' .. opts.mode) end
    vim.system(args, { text = true }, function(res)
        if res.code ~= 0 then
            vim.schedule(function()
                vim.notify(vim.trim(res.stderr or ''), vim.log.levels.WARN, { title = 'rextask' })
            end)
        end
    end)
end

---Run a command in a Rex window, outside overseer.
---@param cmd string[]
---@param opts? {name?: string, key?: string, cwd?: string, minimized?: boolean, focus?: boolean, bounds?: string}
function M.run(cmd, opts)
    opts = opts or {}
    local args = { 'run', '--replace', '--origin', 'nvim', '-C', opts.cwd or vim.fn.getcwd() }
    if opts.name then vim.list_extend(args, { '--name', opts.name }) end
    if opts.key then vim.list_extend(args, { '--key', opts.key }) end
    if opts.minimized then table.insert(args, '--minimized') end
    if opts.focus == false then table.insert(args, '--focus=false') end
    local bounds = opts.bounds or M.config.bounds
    if bounds then vim.list_extend(args, { '--bounds', bounds }) end
    table.insert(args, '--')
    M.exec(vim.list_extend(args, cmd))
end

return M
