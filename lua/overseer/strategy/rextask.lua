---Overseer strategy that runs tasks in native Rex floating windows via `rextask`.
---
---Output is streamed back with `rextask run --follow --plain`, so components
---(on_output_*, neotest's output file / live stream) keep working, and the task
---gets the real exit code. Outside Rex it falls back to another strategy.
local log = require('overseer.log')
local overseer = require('overseer')
local util = require('overseer.util')

---@class (exact) overseer.RextaskStrategyOpts
---@field minimized? boolean Start the window minimized to a capsule (default false)
---@field focus? boolean Focus the window when it opens (default false)
---@field key? string Windows with the same key replace each other (default: task name)
---@field replace? boolean Close the previous window with the same key (default true)
---@field bounds? string Window bounds "x,y,w,h"
---@field fallback? overseer.Serialized Strategy to use outside Rex (default "jobstart")

---@class overseer.RextaskStrategy : overseer.Strategy
---@field opts overseer.RextaskStrategyOpts
---@field bufnr nil|integer
---@field job_id nil|integer
---@field id nil|string rextask id of the current run
local Strategy = {}

local counter = 0
local function new_id()
    counter = counter + 1
    return ('nv%x%x%x'):format(os.time(), vim.fn.getpid(), counter)
end

---@param opts? overseer.RextaskStrategyOpts
---@return overseer.Strategy
function Strategy.new(opts)
    opts = vim.tbl_extend('keep', opts or {}, {
        minimized = false,
        focus = false,
        replace = true,
        fallback = 'jobstart',
    })
    if not require('rextask').available() then
        return require('overseer.strategy').load(opts.fallback)
    end
    return setmetatable({ opts = opts, bufnr = nil, job_id = nil, id = nil }, { __index = Strategy })
end

function Strategy:reset()
    self:_detach()
    if self.bufnr then
        util.soft_delete_buf(self.bufnr)
        self.bufnr = nil
    end
end

---Plain-text mirror of the output, for components that read the task buffer.
function Strategy:get_bufnr()
    return self.bufnr
end

function Strategy:_append(lines)
    if not self.bufnr or not vim.api.nvim_buf_is_valid(self.bufnr) then
        return
    end
    local last = vim.api.nvim_buf_get_lines(self.bufnr, -2, -1, true)[1] or ''
    local new = vim.list_slice(lines)
    new[1] = last .. new[1]
    vim.bo[self.bufnr].modifiable = true
    vim.api.nvim_buf_set_lines(self.bufnr, -2, -1, true, new)
    vim.bo[self.bufnr].modifiable = false
    vim.bo[self.bufnr].modified = false
end

---@param task overseer.Task
function Strategy:start(task)
    local rextask = require('rextask')
    self.id = new_id()
    self.bufnr = vim.api.nvim_create_buf(false, true)
    vim.bo[self.bufnr].modifiable = false

    local cmd = task.cmd
    if type(cmd) == 'string' then
        cmd = { vim.o.shell, vim.o.shellcmdflag, cmd }
    end
    local args = {
        rextask.config.bin, 'run', '--follow', '--plain',
        '--id', self.id,
        '--name', task.name,
        '--key', self.opts.key or task.name,
        '--origin', 'nvim',
        '-C', task.cwd or vim.fn.getcwd(),
        '--focus=' .. tostring(self.opts.focus),
    }
    if self.opts.replace then table.insert(args, '--replace') end
    if self.opts.minimized then table.insert(args, '--minimized') end
    local bounds = self.opts.bounds or rextask.config.bounds
    if bounds then vim.list_extend(args, { '--bounds', bounds }) end
    table.insert(args, '--')
    vim.list_extend(args, cmd)

    local stdout_iter = util.get_stdout_line_iter()
    local function on_output(data)
        self:_append(data)
        task:dispatch('on_output', data)
        local lines = stdout_iter(data)
        if not vim.tbl_isempty(lines) then
            task:dispatch('on_output_lines', lines)
        end
    end

    local job_id
    job_id = overseer.builtin.jobstart(args, {
        cwd = task.cwd,
        -- Inherits Neovim's environment; rextask forwards it into the Rex block.
        env = task.env,
        on_stdout = function(j, data)
            if self.job_id == j then on_output(data) end
        end,
        on_stderr = function(j, data)
            if self.job_id == j then on_output(data) end
        end,
        on_exit = function(j, code)
            if self.job_id ~= j then
                return
            end
            log.debug('rextask %s (%s) exited with code %s', self.id, task.name, code)
            on_output({ '' })
            self.job_id = nil
            if vim.v.exiting == vim.NIL then
                ---@diagnostic disable-next-line: invisible
                task:on_exit(code)
            end
        end,
    })
    if job_id <= 0 then
        log.error('rextask: failed to start %s (is %s executable?)', task.name, rextask.config.bin)
        ---@diagnostic disable-next-line: invisible
        task:on_exit(1)
        return
    end
    self.job_id = job_id
end

---Stop following; the Rex window keeps whatever ran in it.
function Strategy:_detach()
    if self.job_id and self.job_id > 0 then
        local j = self.job_id
        self.job_id = nil
        vim.fn.jobstop(j)
    end
end

function Strategy:stop()
    if self.job_id and self.id then
        require('rextask').stop(self.id)
    end
    self:_detach()
end

function Strategy:dispose()
    self:stop()
    util.soft_delete_buf(self.bufnr)
end

---Show this task's Rex window (used by the neotest attach hook).
function Strategy:show()
    if self.id then require('rextask').show(self.id) end
end

return Strategy
