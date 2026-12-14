---Control a task's Rex window when it completes: bring it up on failure,
---close it on success, ... The rextask counterpart of `open_output`.
local constants = require('overseer.constants')
local STATUS = constants.STATUS

---@type overseer.ComponentFileDefinition
return {
    desc = 'Show or close the Rex window of a rextask task when it completes',
    params = {
        show = {
            desc = 'When to restore and focus the window on completion',
            type = 'enum',
            choices = { 'always', 'failure', 'never' },
            default = 'failure',
        },
        close = {
            desc = 'When to close the window on completion (ignored when it is shown)',
            type = 'enum',
            choices = { 'success', 'never' },
            default = 'never',
        },
        close_delay = {
            desc = 'Seconds to wait before closing',
            type = 'number',
            default = 0,
        },
    },
    constructor = function(params)
        return {
            on_complete = function(_, task, status)
                local s = require('rextask.overseer').strategy(task)
                if not s or not s.id then
                    return
                end
                local id = s.id
                local failed = status == STATUS.FAILURE
                if params.show == 'always' or (params.show == 'failure' and failed) then
                    require('rextask').show(id)
                elseif params.close == 'success' and status == STATUS.SUCCESS then
                    vim.defer_fn(function()
                        require('rextask').close(id)
                    end, params.close_delay * 1000)
                end
            end,
        }
    end,
}
