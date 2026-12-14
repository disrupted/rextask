---Overseer integration helpers.
local M = {}

---Make `rextask` the default strategy for tasks that don't pick one, while
---Neovim runs inside Rex. Covers templates, orchestrator subtasks and
---neotest (overseer has no config option for the default strategy).
---@param strategy_opts? rextask.StrategyOpts
function M.set_default_strategy(strategy_opts)
    local Task = require('overseer.task')
    if Task.__rextask_new then
        return
    end
    if type(Task.new) ~= 'function' then
        vim.notify('rextask: overseer.task has no Task.new, keeping the default strategy', vim.log.levels.WARN)
        return
    end
    local new = Task.new
    Task.__rextask_new = new
    ---@diagnostic disable-next-line: duplicate-set-field
    Task.new = function(opts)
        if opts and not opts.strategy and require('rextask').available() then
            opts.strategy = vim.tbl_extend('force', { 'rextask' }, strategy_opts or {})
        end
        return new(opts)
    end
end

---The rextask strategy of a task, if it runs with one.
---@param task overseer.Task
---@return rextask.Strategy|nil
function M.strategy(task)
    local s = task.strategy
    if s and s.name == 'rextask' and s.show then
        return s --[[@as rextask.Strategy]]
    end
end

---Show the Rex window of an overseer task.
---@param task overseer.Task
function M.show(task)
    local s = M.strategy(task)
    if s then s:show() end
end

return M
